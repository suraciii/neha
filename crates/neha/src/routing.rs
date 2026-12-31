//! Shared HTTP request routing classification for SingleOrigin and Subdomain deployments.
//!
//! Both the Cluster Gateway (`neha-gateway`) and the Host/Space runtime
//! (`neha-host`) dispatch requests across the same deployment topologies.
//! Keeping host normalization, path precedence, DNS label checks, and IP
//! authority detection in this zero-I/O kernel module ensures one source of
//! truth across processes.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::id::Id;

/// Define the router pattern and, for a parameterized path, a client builder.
/// The same `{name}` is an Axum capture and a checked `format!` argument.
/// Callers supply raw path segments; origins and queries belong to the transport.
#[macro_export]
macro_rules! define_api_endpoints {
    ($($name:ident $(, $build:ident($($arg:ident),+))? => $path:literal;)*) => {
        $(
            #[doc = concat!("Route pattern for `", $path, "`.")]
            pub const $name: &str = $path;
            $(
                #[doc = concat!("Build `", $path, "` from unencoded path segments.")]
                pub fn $build($($arg: impl ::std::fmt::Display),+) -> String {
                    format!($path, $($arg = $crate::redact::percent_encoded(&$arg.to_string())),+)
                }
            )?
        )*
    };
}

/// Pass every `/api/bot/*` and `/api/computer/*` route to a consumer.
///
/// The Space HTTP surface and the Computer daemon both call these paths, so
/// they live in the domain crate both can depend on. The consumer receives
/// route entries in the same `NAME => "path";` form as [`define_api_endpoints!`].
///
/// A caller that lists other routes alongside them passes those through
/// `prefix`, `between`, and `suffix` so the combined order stays one stable
/// list; without them the Bot routes are followed directly by the Computer
/// routes.
#[macro_export]
macro_rules! with_computer_bot_endpoints {
    ($consumer:ident) => {
        $crate::with_computer_bot_endpoints! {
            $consumer,
            prefix {}
            between {}
            suffix {}
        }
    };
    ($consumer:ident, prefix { $($prefix:tt)* } between { $($between:tt)* } suffix { $($suffix:tt)* }) => {
        $consumer! {
            $($prefix)*
            BOT_AUDIO_TRANSCRIBE => "/api/bot/audio/transcribe";
            BOT_BOARD => "/api/bot/board";
            BOT_EXPORT => "/api/bot/export";
            BOT_FILES => "/api/bot/files";
            BOT_FILES_BY_ID, bot_files_by_id(id) => "/api/bot/files/{id}";
            BOT_LIBRARY => "/api/bot/library";
            BOT_MESSAGES => "/api/bot/messages";
            BOT_PAGES => "/api/bot/pages";
            BOT_PAGES_BY_PAGE, bot_pages_by_page(page) => "/api/bot/pages/{page}";
            BOT_TASKS => "/api/bot/tasks";
            BOT_TASKS_BY_TASK, bot_tasks_by_task(task) => "/api/bot/tasks/{task}";
            BOT_THREADS => "/api/bot/threads";
            BOT_THREADS_BY_THREAD, bot_threads_by_thread(thread) => "/api/bot/threads/{thread}";
            $($between)*
            COMPUTER_PAIR => "/api/computer/pair";
            COMPUTER_PAIR_TOKEN => "/api/computer/pair-token";
            COMPUTER_SCREEN => "/api/computer/screen";
            COMPUTER_SOCKET => "/api/computer/socket";
            COMPUTER_TICKET => "/api/computer/ticket";
            COMPUTER_UPDATE_ARTIFACT_BY_TARGET_BY_KIND, computer_update_artifact_by_target_by_kind(target, kind) => "/api/computer/update/artifact/{target}/{kind}";
            COMPUTER_UPDATE_DESKTOP_BY_FILENAME, computer_update_desktop_by_filename(filename) => "/api/computer/update/desktop/{filename}";
            COMPUTER_UPDATE_MANIFEST => "/api/computer/update/manifest";
            $($suffix)*
        }
    };
}

/// The deployment addressing topology used to classify incoming HTTP requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutingTopology<'a> {
    /// One public bare domain serves both the Host control plane and a single default Space.
    SingleOrigin {
        /// The public bare host name (without scheme or port).
        domain: &'a str,
        /// The default Space address mounted on the root origin.
        default_address: &'a str,
    },
    /// The bare domain serves the Host control plane and `<address>.<domain>` serves each Space.
    Subdomain {
        /// The public bare host name (without scheme or port).
        domain: &'a str,
    },
}

/// The routing destination selected for an HTTP request's hostname and path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestTarget<'a> {
    /// The internal cluster control surface (`/internal` or `/internal/*`).
    Internal,
    /// Liveness (`readiness = false`, `/healthz`) or readiness (`readiness = true`, `/readyz`).
    Probe {
        /// Whether this probe checks readiness (`/readyz`) rather than liveness (`/healthz`).
        readiness: bool,
    },
    /// The Host control plane (root origin in Subdomain mode, or `/api/host*` in SingleOrigin).
    HostPlane,
    /// The SingleOrigin `/metrics` endpoint, whose owner depends on the receiving process role.
    SingleOriginMetrics,
    /// A request routed to the default Space in SingleOrigin mode.
    SingleOriginSpace {
        /// The configured default Space address.
        address: &'a str,
        /// Whether the path targets the Space API (`/api` or `/api/*`) or a
        /// Space protocol path (`/.well-known/neha-oauth-client/*`) rather
        /// than the browser shell.
        is_api: bool,
    },
    /// A request routed to a named Space subdomain (`<address>.<domain>`) in Subdomain mode.
    SpaceSubdomain {
        /// The validated single DNS label extracted from the request hostname.
        address: &'a str,
    },
    /// The request hostname does not match the deployment's topology.
    UnknownHost,
}

/// Normalizes a public domain or hostname for case-insensitive matching.
#[must_use]
pub fn normalize_domain(domain: &str) -> String {
    domain.trim_end_matches('.').to_ascii_lowercase()
}

/// Returns whether `path` targets the internal cluster control surface.
#[must_use]
pub fn is_internal_path(path: &str) -> bool {
    path == "/internal" || path.starts_with("/internal/")
}

/// Returns `Some(false)` for `/healthz`, `Some(true)` for `/readyz`, and `None` otherwise.
#[must_use]
pub fn is_probe_path(path: &str) -> Option<bool> {
    match path {
        "/healthz" => Some(false),
        "/readyz" => Some(true),
        _ => None,
    }
}

/// Returns whether `path` targets the Host control-plane API (`/api/host` or `/api/host/*`).
#[must_use]
pub fn is_host_api_path(path: &str) -> bool {
    path == "/api/host" || path.starts_with("/api/host/")
}

/// The canonical base path of the Host Push Relay API.
pub const PUSH_RELAY_PATH: &str = "/api/push-relay";

/// Pass every Push Relay sub-route (relative to [`PUSH_RELAY_PATH`]) to a consumer.
///
/// The Push Relay server (`neha-push-relay`) mounts each path under
/// [`PUSH_RELAY_PATH`], and `neha-wire` emits the same sub-routes for clients
/// (such as Android `Endpoints.PushRelay`) that already hold a normalized relay
/// base URL.
#[macro_export]
macro_rules! with_push_relay_endpoints {
    ($consumer:ident) => {
        $consumer! {
            CHANNELS => "/channels";
            CHANNELS_BY_CHANNEL_ID, channels_by_channel_id(channel_id) => "/channels/{channel_id}";
            PUSH_BY_CHANNEL_ID, push_by_channel_id(channel_id) => "/push/{channel_id}";
            STREAM => "/stream";
            POLL => "/poll";
            ACK => "/ack";
        }
    };
}

/// Push Relay sub-route constants and builders relative to [`PUSH_RELAY_PATH`].
pub mod push_relay {
    crate::with_push_relay_endpoints!(define_api_endpoints);
}

/// Returns whether `path` targets the Host Push Relay API
/// (`/api/push-relay` or `/api/push-relay/*`).
///
/// The relay lives on the Host control plane in every topology, so a
/// SingleOrigin deployment must route these paths to the Host instead of the
/// default Space.
#[must_use]
pub fn is_push_relay_path(path: &str) -> bool {
    path == PUSH_RELAY_PATH || path.starts_with("/api/push-relay/")
}

/// Returns whether `value` has the exact shape of a Push Relay channel id:
/// 16 to 64 ASCII letters, digits, hyphens, or underscores.
///
/// Both the relay routes and the Space's internal delivery rewrite enforce
/// this one rule, so a subscription endpoint can never smuggle a path segment
/// or query past the trusted rewrite.
#[must_use]
pub fn is_push_relay_channel_id(value: &str) -> bool {
    (16..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Normalizes an operator-supplied custom Push Relay base URL.
///
/// Accepts an HTTPS origin or an HTTPS URL whose path is `/api/push-relay`
/// (with optional trailing slash), returning the base ending in
/// `/api/push-relay`. Returns `None` for anything else.
#[must_use]
pub fn normalize_custom_relay_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    let url = url::Url::parse(trimmed).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() && path != PUSH_RELAY_PATH {
        return None;
    }
    let host = url.host_str()?;
    let port = url.port().filter(|port| *port != 443);
    let authority = match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    Some(format!("https://{authority}{PUSH_RELAY_PATH}"))
}

/// Returns whether `path` targets a Space protocol path outside `/api`.
///
/// The OAuth Client ID Metadata Document (`/.well-known/neha-oauth-client/*`)
/// is served by the Space that the document's origin names, so a SingleOrigin
/// deployment routes it to the default Space rather than the Host plane.
#[must_use]
pub fn is_space_well_known_path(path: &str) -> bool {
    path.starts_with("/.well-known/neha-oauth-client/")
}

/// Returns the Automation a Webhook ingress path names, or `None` for every
/// other path shape.
///
/// A Webhook path is exactly `/hooks/v1/<automation_id>`: one non-empty
/// segment that parses as a canonical [`Id`]. A trailing slash, a second
/// segment, or a non-canonical id names no hook. The Gateway and the Space's
/// request guard share this one rule, so a malformed path is refused before
/// it can wake a cold Space or reach a credential check.
#[must_use]
pub fn space_webhook_automation_id(path: &str) -> Option<Id> {
    let segment = path.strip_prefix("/hooks/v1/")?;
    if segment.is_empty() || segment.contains('/') {
        return None;
    }
    segment.parse().ok()
}

/// Returns whether `path` is exactly one Webhook ingress route
/// (`/hooks/v1/<automation_id>` naming a canonical Automation id).
#[must_use]
pub fn is_space_webhook_path(path: &str) -> bool {
    space_webhook_automation_id(path).is_some()
}

/// Returns whether `path` sits in the Webhook ingress namespace (`/hooks/v1`
/// or `/hooks/v1/*`), whether or not it names a canonical Automation.
///
/// The Gateway answers every such path that [`is_space_webhook_path`]
/// refuses with the uniform JSON 404 before it consults the routing
/// directory, so a probe can never wake a cold Space.
#[must_use]
pub fn is_space_webhook_namespace(path: &str) -> bool {
    path == "/hooks/v1" || path.starts_with("/hooks/v1/")
}

/// Returns whether `path` targets a Space API or protocol endpoint: `/api`,
/// `/api/*`, the Space's OAuth client metadata document, or a Webhook ingress
/// route.
///
/// Every one of these is served by the Space that owns the origin, so a
/// SingleOrigin deployment routes them to the default Space rather than the
/// Host plane or the browser shell.
#[must_use]
pub fn is_space_api_path(path: &str) -> bool {
    path == "/api"
        || path.starts_with("/api/")
        || is_space_well_known_path(path)
        || is_space_webhook_path(path)
}

/// Which family of public origin route a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicSnapshotKind {
    /// A read-only Page snapshot under `/p/`.
    Page,
    /// A published Bot template under `/t/`.
    Template,
    /// A 24-hour temporary Bot chat link under `/c/`.
    TempChat,
}

/// One public origin route path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicSnapshotPath<'a> {
    /// The Standalone SingleOrigin link `/p/<token>`, `/t/<token>`, or `/c/<token>`:
    /// the single default Space is implicit.
    Token {
        /// Whether the link names a Page, a Bot template, or a temporary chat.
        kind: PublicSnapshotKind,
        /// The opaque bearer token segment.
        token: &'a str,
        /// Whether the path carries the template `/download` suffix.
        download: bool,
        /// Whether the path carries the temporary chat `/messages` suffix.
        messages: bool,
    },
    /// The Space-scoped link `/p/<space_id>/<token>`, `/t/<space_id>/<token>`,
    /// or `/c/<space_id>/<token>` that a multi-Space Subdomain or Cluster
    /// deployment routes through its Space directory.
    Space {
        /// Whether the link names a Page, a Bot template, or a temporary chat.
        kind: PublicSnapshotKind,
        /// The immutable Space identifier named by the link.
        space_id: Id,
        /// The opaque bearer token segment.
        token: &'a str,
        /// Whether the path carries the template `/download` suffix.
        download: bool,
        /// Whether the path carries the temporary chat `/messages` suffix.
        messages: bool,
    },
}

impl<'a> PublicSnapshotPath<'a> {
    /// Whether the path names a Page, a Bot template, or a temporary chat.
    #[must_use]
    pub fn kind(&self) -> PublicSnapshotKind {
        match self {
            Self::Token { kind, .. } | Self::Space { kind, .. } => *kind,
        }
    }

    /// The opaque bearer token segment.
    #[must_use]
    pub fn token(&self) -> &'a str {
        match self {
            Self::Token { token, .. } | Self::Space { token, .. } => token,
        }
    }

    /// The immutable Space identifier, when the path is Space-scoped.
    #[must_use]
    pub fn space_id(&self) -> Option<Id> {
        match self {
            Self::Token { .. } => None,
            Self::Space { space_id, .. } => Some(*space_id),
        }
    }

    /// Whether the path carries the template `/download` suffix.
    #[must_use]
    pub fn download(&self) -> bool {
        match self {
            Self::Token { download, .. } | Self::Space { download, .. } => *download,
        }
    }

    /// Whether the path carries the temporary chat `/messages` suffix.
    #[must_use]
    pub fn messages(&self) -> bool {
        match self {
            Self::Token { messages, .. } | Self::Space { messages, .. } => *messages,
        }
    }
}

/// Parses a public origin path, or returns `None` for every other shape.
///
/// A path is one of:
/// - `/p/<token>` or `/p/<space_id>/<token>` for a Page snapshot;
/// - `/t/<token>` or `/t/<space_id>/<token>` for a published Bot template;
/// - `/t/<token>/download` or `/t/<space_id>/<token>/download` for the
///   template's downloadable `.neha-bot` bytes;
/// - `/c/<token>` or `/c/<space_id>/<token>` for a temporary Bot chat page;
/// - `/c/<token>/messages` or `/c/<space_id>/<token>/messages` for posting
///   messages to a temporary Bot chat.
#[must_use]
pub fn classify_public_snapshot_path(path: &str) -> Option<PublicSnapshotPath<'_>> {
    let (kind, rest) = if let Some(rest) = path.strip_prefix("/p/") {
        (PublicSnapshotKind::Page, rest)
    } else if let Some(rest) = path.strip_prefix("/t/") {
        (PublicSnapshotKind::Template, rest)
    } else {
        (PublicSnapshotKind::TempChat, path.strip_prefix("/c/")?)
    };
    let mut segments = rest.split('/');
    let first = segments.next().filter(|segment| !segment.is_empty())?;
    let second = segments.next();
    let third = segments.next();
    if segments.next().is_some() {
        return None;
    }
    match (second, third) {
        (None, None) => Some(PublicSnapshotPath::Token {
            kind,
            token: first,
            download: false,
            messages: false,
        }),
        (Some(second), None) if !second.is_empty() => {
            if kind == PublicSnapshotKind::Template && second == "download" {
                return Some(PublicSnapshotPath::Token {
                    kind,
                    token: first,
                    download: true,
                    messages: false,
                });
            }
            if kind == PublicSnapshotKind::TempChat && second == "messages" {
                return Some(PublicSnapshotPath::Token {
                    kind,
                    token: first,
                    download: false,
                    messages: true,
                });
            }
            Some(PublicSnapshotPath::Space {
                kind,
                space_id: first.parse::<Id>().ok()?,
                token: second,
                download: false,
                messages: false,
            })
        }
        (Some(second), Some(third))
            if kind == PublicSnapshotKind::Template
                && !second.is_empty()
                && third == "download" =>
        {
            Some(PublicSnapshotPath::Space {
                kind,
                space_id: first.parse::<Id>().ok()?,
                token: second,
                download: true,
                messages: false,
            })
        }
        (Some(second), Some(third))
            if kind == PublicSnapshotKind::TempChat
                && !second.is_empty()
                && third == "messages" =>
        {
            Some(PublicSnapshotPath::Space {
                kind,
                space_id: first.parse::<Id>().ok()?,
                token: second,
                download: false,
                messages: true,
            })
        }
        _ => None,
    }
}

/// Returns whether `path` belongs to the Hosted Console's own routes.
///
/// The Console owns `/console*` and the legacy top-level pages it absorbed:
/// `/admin*`, `/account`, and `/your-spaces`. Matching is strict about segment
/// boundaries, so `/console-other` stays an ordinary Space path. A trailing
/// slash names the same page, including `/console.html/` and `/host.html/`.
#[must_use]
pub fn is_console_path(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    matches!(
        path,
        "/console" | "/console.html" | "/host.html" | "/admin" | "/account" | "/your-spaces"
    ) || path.starts_with("/console/")
        || path.starts_with("/admin/")
}

/// Returns whether `path` belongs to a Deployment's public client-installer
/// download routes.
///
/// The Control Plane owns `/downloads` and `/downloads/*` on every deployment:
/// a phone that scans an installer QR code carries no Session, so the routes
/// stay public and must reach the Host plane in SingleOrigin mode too. Matching
/// is strict about the segment boundary, so `/downloads-other` stays an ordinary
/// Space path.
#[must_use]
pub fn is_client_downloads_path(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    path == "/downloads" || path.starts_with("/downloads/")
}

/// Returns whether a `Host` header authority names an IP literal (IPv4 or
/// bracketed IPv6) with an optional valid non-zero port.
#[must_use]
pub fn is_ip_authority(value: &str) -> bool {
    if value.contains('@') {
        return false;
    }
    if let Some(rest) = value.strip_prefix('[') {
        let Some((addr, tail)) = rest.split_once(']') else {
            return false;
        };
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return false;
            };
            if port.parse::<u16>().ok().is_none_or(|port| port == 0) {
                return false;
            }
        }
        return addr.parse::<Ipv6Addr>().is_ok();
    }
    let (addr, port) = match value.split_once(':') {
        Some((addr, port)) => (addr, Some(port)),
        None => (value, None),
    };
    if let Some(port) = port
        && port.parse::<u16>().ok().is_none_or(|port| port == 0)
    {
        return false;
    }
    addr.parse::<Ipv4Addr>().is_ok()
}

/// Returns whether `label` is a valid single DNS hostname label (1..=63 ASCII
/// alphanumeric bytes with optional interior hyphens).
#[must_use]
pub fn valid_subdomain_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label.as_bytes()[0].is_ascii_alphanumeric()
        && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Validates and canonicalizes an Operator-configured custom Space hostname.
///
/// A custom Space host must be a bare DNS hostname (no scheme, port, path,
/// query, fragment, credentials, or IP literal), must not be `localhost` or
/// `*.localhost`, must stay disjoint from `root_domain` and `*.<root_domain>`
/// (which belong to the Control Plane and built-in Space subdomains), and must
/// not equal `public_pages_host` when one is configured.
pub fn normalize_custom_space_host(
    raw: &str,
    root_domain: &str,
    public_pages_host: Option<&str>,
) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("custom domain cannot be empty");
    }
    if trimmed.contains("://")
        || trimmed.contains('/')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err("custom domain must be a bare hostname without scheme, port, or path");
    }
    let without_trailing_dot = trimmed.strip_suffix('.').unwrap_or(trimmed);
    let host = without_trailing_dot.to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return Err("custom domain must be between 1 and 253 characters");
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || !labels.iter().all(|label| valid_subdomain_label(label)) {
        return Err("custom domain must be a valid DNS hostname");
    }
    // Reject IP literals and all-numeric final labels (RFC 1123 / WHATWG host rules).
    if host.parse::<std::net::IpAddr>().is_ok()
        || labels
            .last()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("custom domain must be a DNS hostname, not an IP address");
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err("custom domain must not be a localhost address");
    }
    let root = normalize_domain(root_domain);
    if !root.is_empty() && (host == root || host.ends_with(&format!(".{root}"))) {
        return Err("custom domain must stay outside the deployment domain and its subdomains");
    }
    if let Some(pages) = public_pages_host {
        let pages = normalize_domain(pages);
        if !pages.is_empty() && host == pages {
            return Err("custom domain must differ from the public pages origin");
        }
    }
    Ok(host)
}

/// Classifies a request path on a SingleOrigin deployment's matched root origin.
#[must_use]
pub fn classify_single_origin_path<'a>(default_address: &'a str, path: &str) -> RequestTarget<'a> {
    if is_internal_path(path) {
        return RequestTarget::Internal;
    }
    if let Some(readiness) = is_probe_path(path) {
        return RequestTarget::Probe { readiness };
    }
    if path == "/metrics" {
        return RequestTarget::SingleOriginMetrics;
    }
    if is_host_api_path(path)
        || is_push_relay_path(path)
        || is_console_path(path)
        || is_client_downloads_path(path)
    {
        return RequestTarget::HostPlane;
    }
    RequestTarget::SingleOriginSpace {
        address: default_address,
        is_api: is_space_api_path(path),
    }
}

/// Classifies an incoming HTTP request by its topology, hostname (without port), and path.
///
/// `/internal*` and probe paths (`/healthz`, `/readyz`) are classified before
/// host matching so internal calls and Pod IP probes do not require a public
/// domain `Host` header. Host matching ignores trailing dots and ASCII case;
/// callers that look up `SpaceSubdomain { address }` in a case-sensitive map
/// should pass a lowercased hostname (for example via [`normalize_domain`]).
#[must_use]
pub fn classify_request<'a>(
    topology: RoutingTopology<'a>,
    hostname: &'a str,
    path: &str,
) -> RequestTarget<'a> {
    if is_internal_path(path) {
        return RequestTarget::Internal;
    }
    if let Some(readiness) = is_probe_path(path) {
        return RequestTarget::Probe { readiness };
    }
    let host = hostname.trim_end_matches('.');
    if host.is_empty() {
        return RequestTarget::UnknownHost;
    }
    match topology {
        RoutingTopology::SingleOrigin {
            domain,
            default_address,
        } => {
            let domain = domain.trim_end_matches('.');
            if !domain.is_empty() && host.eq_ignore_ascii_case(domain) {
                classify_single_origin_path(default_address, path)
            } else {
                RequestTarget::UnknownHost
            }
        }
        RoutingTopology::Subdomain { domain } => {
            let domain = domain.trim_end_matches('.');
            if domain.is_empty() {
                return RequestTarget::UnknownHost;
            }
            if host.eq_ignore_ascii_case(domain) {
                return RequestTarget::HostPlane;
            }
            if let Some(address) = strip_domain_suffix(host, domain)
                && valid_subdomain_label(address)
            {
                return RequestTarget::SpaceSubdomain { address };
            }
            RequestTarget::UnknownHost
        }
    }
}

fn strip_domain_suffix<'a>(host: &'a str, domain: &str) -> Option<&'a str> {
    let suffix_len = domain.len().checked_add(1)?;
    if host.len() <= suffix_len {
        return None;
    }
    let split = host.len() - suffix_len;
    if !host.is_char_boundary(split) {
        return None;
    }
    let (prefix, suffix) = host.split_at(split);
    let rest = suffix.strip_prefix('.')?;
    rest.eq_ignore_ascii_case(domain).then_some(prefix)
}

#[cfg(test)]
mod tests {
    use super::{
        PublicSnapshotKind, PublicSnapshotPath, RequestTarget, RoutingTopology,
        classify_public_snapshot_path, classify_request, classify_single_origin_path,
        is_client_downloads_path, is_console_path, is_host_api_path, is_internal_path,
        is_ip_authority, is_probe_path, is_push_relay_channel_id, is_push_relay_path,
        is_space_api_path, is_space_webhook_namespace, is_space_webhook_path,
        is_space_well_known_path, normalize_custom_relay_url, normalize_domain,
        space_webhook_automation_id, valid_subdomain_label,
    };
    use crate::id::Id;

    #[test]
    fn normalize_domain_strips_trailing_dots_and_lowercases() {
        assert_eq!(normalize_domain("Neha.Example."), "neha.example");
        assert_eq!(normalize_domain("NEHA.EXAMPLE..."), "neha.example");
        assert_eq!(normalize_domain("localhost"), "localhost");
    }

    #[test]
    fn path_predicates_enforce_segment_boundaries() {
        assert!(is_internal_path("/internal"));
        assert!(is_internal_path("/internal/spaces/123/wake"));
        assert!(!is_internal_path("/internal-other"));

        assert_eq!(is_probe_path("/healthz"), Some(false));
        assert_eq!(is_probe_path("/readyz"), Some(true));
        assert_eq!(is_probe_path("/healthz/extra"), None);
        assert_eq!(is_probe_path("/metrics"), None);

        assert!(is_host_api_path("/api/host"));
        assert!(is_host_api_path("/api/host/config"));
        assert!(!is_host_api_path("/api/host-extra"));

        assert!(is_push_relay_path("/api/push-relay"));
        assert!(is_push_relay_path("/api/push-relay/channels"));
        assert!(is_push_relay_path("/api/push-relay/push/id"));
        assert!(is_push_relay_path("/api/push-relay/stream"));
        assert!(!is_push_relay_path("/api/push-relay-other"));
        assert!(!is_push_relay_path("/api/push-relayfoo"));
        assert!(!is_push_relay_path("/api/push"));

        assert!(is_push_relay_channel_id("abcdefghijklmnop"));
        assert!(is_push_relay_channel_id(&"A".repeat(64)));
        assert!(is_push_relay_channel_id("abc_DEF-0123456789"));
        assert!(!is_push_relay_channel_id("short"));
        assert!(!is_push_relay_channel_id(&"A".repeat(65)));
        assert!(!is_push_relay_channel_id("abcdefghijklmnop/extra"));
        assert!(!is_push_relay_channel_id("abcdefghijklmnop?x=1"));

        assert!(is_client_downloads_path("/downloads"));
        assert!(is_client_downloads_path("/downloads/"));
        assert!(is_client_downloads_path("/downloads/android"));
        assert!(is_client_downloads_path(
            "/downloads/Neha-2026.12.1-mac-arm64.dmg"
        ));
        assert!(!is_client_downloads_path("/downloads-other"));
        assert!(!is_client_downloads_path("/download"));
        assert!(
            !is_client_downloads_path("/"),
            "the root stays the Space shell"
        );

        assert!(is_space_api_path("/api"));
        assert!(is_space_api_path("/api/me"));
        assert!(!is_space_api_path("/api-docs"));
        assert!(is_space_well_known_path(
            "/.well-known/neha-oauth-client/0123456789abcdef.json"
        ));
        assert!(is_space_api_path(
            "/.well-known/neha-oauth-client/0123456789abcdef.json"
        ));
        assert!(!is_space_well_known_path("/.well-known/neha-oauth-client"));
        assert!(!is_space_api_path("/.well-known/neha-oauth-client"));
        assert!(!is_space_api_path("/.well-known/other"));

        assert!(is_console_path("/console"));
        assert!(is_console_path("/console/"));
        assert!(is_console_path("/console/spaces"));
        assert!(is_console_path("/console/admin/tab"));
        assert!(is_console_path("/admin"));
        assert!(is_console_path("/admin/"));
        assert!(is_console_path("/admin/accounts"));
        assert!(is_console_path("/account"));
        assert!(is_console_path("/account/"));
        assert!(is_console_path("/your-spaces"));
        assert!(is_console_path("/your-spaces/"));
        assert!(!is_console_path("/console-other"));
        assert!(!is_console_path("/account-extra"));
        assert!(!is_console_path("/your-spaces-extra"));
        assert!(is_console_path("/console.html"));
        assert!(is_console_path("/console.html/"));
        assert!(is_console_path("/host.html"));
        assert!(is_console_path("/host.html/"));
        assert!(!is_console_path("/settings"));
        assert!(!is_console_path("/settings/general"));
        assert!(!is_console_path(""));
    }

    #[test]
    fn webhook_paths_name_exactly_one_canonical_automation() {
        let automation_id = Id::new();
        let path = format!("/hooks/v1/{automation_id}");
        assert!(is_space_webhook_path(&path));
        assert!(is_space_webhook_namespace(&path));
        assert_eq!(space_webhook_automation_id(&path), Some(automation_id));
        assert!(
            is_space_api_path(&path),
            "a Webhook route belongs to the Space that owns the origin"
        );

        for other in [
            "/api",
            "/api/hooks/v1/x",
            "/hooks",
            "/hooks/v1/01890a5d-ac96-474b-bcce-b302099a8057/token",
        ] {
            assert!(!is_space_webhook_path(other), "{other:?}");
        }
        // The namespace is wider than the route: its malformed members get
        // the Gateway's uniform 404, never a Space lookup.
        for (path, in_namespace) in [
            ("/hooks", false),
            ("/hooks/v1", true),
            ("/hooks/v1/", true),
            ("/hooks/v1/01890a5d-ac96-474b-bcce-b302099a8057/token", true),
            ("/hooks/v10/x", false),
            ("/hooks/v1x", false),
        ] {
            assert_eq!(is_space_webhook_namespace(path), in_namespace, "{path:?}");
            assert!(!is_space_api_path(path), "{path:?}");
        }

        // The segment must be one canonical identifier: no trailing slash,
        // no second segment, and no non-canonical or non-v7 UUID spelling.
        for malformed in [
            format!("/hooks/v1/{automation_id}/"),
            format!("/hooks/v1/{automation_id}/extra"),
            format!("/hooks/v1//{automation_id}"),
            "/hooks/v1/not-an-id".to_owned(),
            "/hooks/v1/01890a5d-ac96-474b-bcce-b302099a8057".to_owned(),
            format!("/hooks/v1/{}", automation_id.to_string().to_uppercase()),
            format!("/hooks/v1/{}", automation_id.to_string().replace('-', "")),
            "/hooks/v1/%2F".to_owned(),
        ] {
            assert_eq!(
                space_webhook_automation_id(&malformed),
                None,
                "{malformed:?}"
            );
            assert!(!is_space_webhook_path(&malformed), "{malformed:?}");
            assert!(is_space_webhook_namespace(&malformed), "{malformed:?}");
        }
    }

    #[test]
    fn single_origin_path_precedence_separates_internal_probes_metrics_host_and_space() {
        assert_eq!(
            classify_single_origin_path("default", "/internal"),
            RequestTarget::Internal
        );
        assert_eq!(
            classify_single_origin_path("default", "/internal/spaces/id/wake"),
            RequestTarget::Internal
        );
        assert_eq!(
            classify_single_origin_path("default", "/healthz"),
            RequestTarget::Probe { readiness: false }
        );
        assert_eq!(
            classify_single_origin_path("default", "/readyz"),
            RequestTarget::Probe { readiness: true }
        );
        assert_eq!(
            classify_single_origin_path("default", "/metrics"),
            RequestTarget::SingleOriginMetrics
        );
        assert_eq!(
            classify_single_origin_path("default", "/api/host"),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_single_origin_path("default", "/api/host/setup"),
            RequestTarget::HostPlane
        );
        for path in [
            "/api/push-relay",
            "/api/push-relay/channels",
            "/api/push-relay/push/id",
            "/api/push-relay/stream",
            "/api/push-relay/poll",
            "/api/push-relay/ack",
        ] {
            assert_eq!(
                classify_single_origin_path("default", path),
                RequestTarget::HostPlane,
                "{path}"
            );
        }
        for path in ["/api/push-relay-other", "/api/push-relayfoo", "/api/push"] {
            assert_eq!(
                classify_single_origin_path("default", path),
                RequestTarget::SingleOriginSpace {
                    address: "default",
                    is_api: true,
                },
                "{path}"
            );
        }
        assert_eq!(
            classify_single_origin_path("default", "/admin"),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_single_origin_path("default", "/admin/"),
            RequestTarget::HostPlane
        );
        for path in [
            "/console",
            "/console/spaces",
            "/console/admin/tab",
            "/account",
            "/your-spaces",
            "/console.html",
            "/console.html/",
            "/host.html",
            "/host.html/",
            "/account/",
            "/your-spaces/",
        ] {
            assert_eq!(
                classify_single_origin_path("default", path),
                RequestTarget::HostPlane,
                "{path}"
            );
        }
        for path in [
            "/console-other",
            "/account-extra",
            "/your-spaces-extra",
            "/settings",
            "/settings/general",
        ] {
            assert_eq!(
                classify_single_origin_path("default", path),
                RequestTarget::SingleOriginSpace {
                    address: "default",
                    is_api: false,
                },
                "{path}"
            );
        }
        assert_eq!(
            classify_single_origin_path("default", "/api"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        assert_eq!(
            classify_single_origin_path("default", "/api/me"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        assert_eq!(
            classify_single_origin_path("default", "/api/host-extra"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        // The OAuth client metadata document is a Space protocol path: it
        // must reach (and wake) the default Space, never the Host plane.
        assert_eq!(
            classify_single_origin_path(
                "default",
                "/.well-known/neha-oauth-client/0123456789abcdef.json"
            ),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        assert_eq!(
            classify_single_origin_path("default", "/"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: false,
            }
        );
        // A Webhook delivery reaches (and may wake) the default Space as an
        // API request, never the Host plane or the browser shell.
        let path = format!("/hooks/v1/{}", Id::new());
        assert_eq!(
            classify_single_origin_path("default", &path),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        for shell in ["/hooks", "/hooks/v1", "/hooks/v1/not-an-id"] {
            assert_eq!(
                classify_single_origin_path("default", shell),
                RequestTarget::SingleOriginSpace {
                    address: "default",
                    is_api: false,
                },
                "{shell}"
            );
        }
        assert_eq!(
            classify_single_origin_path("default", "/assets/app.js"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: false,
            }
        );
    }

    #[test]
    fn public_snapshot_paths_accept_one_token_or_a_space_id_and_one_token() {
        let space_id = Id::new();
        let space = space_id.to_string();
        assert_eq!(
            classify_public_snapshot_path("/p/token-value"),
            Some(PublicSnapshotPath::Token {
                kind: PublicSnapshotKind::Page,
                token: "token-value",
                download: false,
                messages: false,
            })
        );
        assert_eq!(
            classify_public_snapshot_path(&format!("/p/{space}/token-value")),
            Some(PublicSnapshotPath::Space {
                kind: PublicSnapshotKind::Page,
                space_id,
                token: "token-value",
                download: false,
                messages: false,
            })
        );
        for rejected in [
            "/p",
            "/p/",
            "/p//token",
            "/p/token/",
            "/p/token/download",
            "/p/token/messages",
            "/p/token/extra",
            &format!("/p/{space}/"),
            &format!("/p/{space}/tok/extra"),
            &format!("/p/{space}/tok/download"),
            &format!("/p/{space}/tok/messages"),
            "/p/not-an-id/token",
            "/p/01890a5d-ac96-474b-bcce-b302099a8057/token",
            "/pages/token",
        ] {
            assert_eq!(
                classify_public_snapshot_path(rejected),
                None,
                "{rejected:?}"
            );
        }
    }

    #[test]
    fn public_template_paths_support_both_scopes_and_the_download_suffix() {
        let space_id = Id::new();
        let space = space_id.to_string();
        for (path, expected) in [
            (
                "/t/token-value".to_owned(),
                PublicSnapshotPath::Token {
                    kind: PublicSnapshotKind::Template,
                    token: "token-value",
                    download: false,
                    messages: false,
                },
            ),
            (
                "/t/token-value/download".to_owned(),
                PublicSnapshotPath::Token {
                    kind: PublicSnapshotKind::Template,
                    token: "token-value",
                    download: true,
                    messages: false,
                },
            ),
            (
                format!("/t/{space}/token-value"),
                PublicSnapshotPath::Space {
                    kind: PublicSnapshotKind::Template,
                    space_id,
                    token: "token-value",
                    download: false,
                    messages: false,
                },
            ),
            (
                format!("/t/{space}/token-value/download"),
                PublicSnapshotPath::Space {
                    kind: PublicSnapshotKind::Template,
                    space_id,
                    token: "token-value",
                    download: true,
                    messages: false,
                },
            ),
        ] {
            let classified = classify_public_snapshot_path(&path).expect(&path);
            assert_eq!(classified, expected, "{path}");
            assert_eq!(classified.kind(), PublicSnapshotKind::Template, "{path}");
            assert_eq!(classified.token(), expected.token(), "{path}");
            assert_eq!(classified.space_id(), expected.space_id(), "{path}");
            assert_eq!(classified.download(), expected.download(), "{path}");
            assert!(!classified.messages(), "{path}");
        }

        // A canonical Space id under a two-segment template path is a token
        // form: the handler's 43-character token check still refuses it.
        assert_eq!(
            classify_public_snapshot_path(&format!("/t/{space}/download")),
            Some(PublicSnapshotPath::Token {
                kind: PublicSnapshotKind::Template,
                token: &space,
                download: true,
                messages: false,
            })
        );

        for rejected in [
            "/t".to_owned(),
            "/t/".to_owned(),
            "/t//token".to_owned(),
            "/t/token/".to_owned(),
            "/t/token/extra".to_owned(),
            "/t/token/messages".to_owned(),
            "/t/token/download/extra".to_owned(),
            "/t/token/downloads".to_owned(),
            "/t//download".to_owned(),
            "/t/token//download".to_owned(),
            "/t/token/download/".to_owned(),
            format!("/t/{space}/"),
            format!("/t/{space}/token/extra"),
            format!("/t/{space}/token/messages"),
            format!("/t/{space}/token/download/extra"),
            "/t/not-an-id/token".to_owned(),
            "/t/not-an-id/token/download".to_owned(),
            "/templates/token".to_owned(),
        ] {
            assert_eq!(
                classify_public_snapshot_path(&rejected),
                None,
                "{rejected:?}"
            );
        }
    }

    #[test]
    fn public_temp_chat_paths_support_both_scopes_and_the_messages_suffix() {
        let space_id = Id::new();
        let space = space_id.to_string();
        for (path, expected) in [
            (
                "/c/token-value".to_owned(),
                PublicSnapshotPath::Token {
                    kind: PublicSnapshotKind::TempChat,
                    token: "token-value",
                    download: false,
                    messages: false,
                },
            ),
            (
                "/c/token-value/messages".to_owned(),
                PublicSnapshotPath::Token {
                    kind: PublicSnapshotKind::TempChat,
                    token: "token-value",
                    download: false,
                    messages: true,
                },
            ),
            (
                format!("/c/{space}/token-value"),
                PublicSnapshotPath::Space {
                    kind: PublicSnapshotKind::TempChat,
                    space_id,
                    token: "token-value",
                    download: false,
                    messages: false,
                },
            ),
            (
                format!("/c/{space}/token-value/messages"),
                PublicSnapshotPath::Space {
                    kind: PublicSnapshotKind::TempChat,
                    space_id,
                    token: "token-value",
                    download: false,
                    messages: true,
                },
            ),
        ] {
            let classified = classify_public_snapshot_path(&path).expect(&path);
            assert_eq!(classified, expected, "{path}");
            assert_eq!(classified.kind(), PublicSnapshotKind::TempChat, "{path}");
            assert_eq!(classified.token(), expected.token(), "{path}");
            assert_eq!(classified.space_id(), expected.space_id(), "{path}");
            assert!(!classified.download(), "{path}");
            assert_eq!(classified.messages(), expected.messages(), "{path}");
        }

        for rejected in [
            "/c".to_owned(),
            "/c/".to_owned(),
            "/c//token".to_owned(),
            "/c/token/".to_owned(),
            "/c/token/download".to_owned(),
            "/c/token/extra".to_owned(),
            "/c/token/messages/extra".to_owned(),
            format!("/c/{space}/"),
            format!("/c/{space}/token/download"),
            format!("/c/{space}/token/extra"),
            format!("/c/{space}/token/messages/extra"),
            "/c/not-an-id/token".to_owned(),
            "/c/not-an-id/token/messages".to_owned(),
            "/chat/token".to_owned(),
        ] {
            assert_eq!(
                classify_public_snapshot_path(&rejected),
                None,
                "{rejected:?}"
            );
        }
    }

    #[test]
    fn classify_request_handles_single_origin_and_unknown_hosts() {
        let topology = RoutingTopology::SingleOrigin {
            domain: "neha.example",
            default_address: "default",
        };
        assert_eq!(
            classify_request(topology, "Neha.Example.", "/api/host/config"),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_request(topology, "neha.example", "/metrics"),
            RequestTarget::SingleOriginMetrics
        );
        assert_eq!(
            classify_request(topology, "neha.example", "/api/me"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        assert_eq!(
            classify_request(topology, "neha.example", "/"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: false,
            }
        );
        // An unauthenticated phone scanning an installer QR code must reach the
        // Control Plane, never the default Space.
        assert_eq!(
            classify_request(topology, "neha.example", "/downloads/android"),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_request(
                topology,
                "neha.example",
                "/downloads/Neha-2026.12.1-release.apk"
            ),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_request(topology, "neha.example", "/downloads-other"),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: false,
            },
            "a path that merely starts like the downloads prefix stays a Space path"
        );
        assert_eq!(
            classify_request(
                topology,
                "neha.example",
                "/.well-known/neha-oauth-client/0123456789abcdef.json"
            ),
            RequestTarget::SingleOriginSpace {
                address: "default",
                is_api: true,
            }
        );
        assert_eq!(
            classify_request(topology, "team.neha.example", "/api/me"),
            RequestTarget::UnknownHost
        );
        assert_eq!(
            classify_request(topology, "other.example", "/"),
            RequestTarget::UnknownHost
        );
        // Internal and probe paths stay recognized regardless of Host header.
        assert_eq!(
            classify_request(topology, "gateway.internal", "/internal/spaces/id/freeze"),
            RequestTarget::Internal
        );
        assert_eq!(
            classify_request(topology, "10.42.0.9", "/healthz"),
            RequestTarget::Probe { readiness: false }
        );
        assert_eq!(
            classify_request(topology, "", "/readyz"),
            RequestTarget::Probe { readiness: true }
        );
    }

    #[test]
    fn classify_request_handles_subdomain_routing_and_normalization() {
        let topology = RoutingTopology::Subdomain {
            domain: "Neha.Example.",
        };
        assert_eq!(
            classify_request(topology, "neha.example", "/api/host/config"),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_request(topology, "NEHA.EXAMPLE.", "/"),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_request(topology, "team-1.neha.example", "/api/me"),
            RequestTarget::SpaceSubdomain { address: "team-1" }
        );
        // Subdomain mode already sends every path on a Space host to that
        // Space; the Host origin keeps the metadata path on the Host plane.
        assert_eq!(
            classify_request(
                topology,
                "team-1.neha.example",
                "/.well-known/neha-oauth-client/0123456789abcdef.json"
            ),
            RequestTarget::SpaceSubdomain { address: "team-1" }
        );
        assert_eq!(
            classify_request(
                topology,
                "neha.example",
                "/.well-known/neha-oauth-client/0123456789abcdef.json"
            ),
            RequestTarget::HostPlane
        );
        assert_eq!(
            classify_request(topology, "Alpha.Neha.Example.", "/"),
            RequestTarget::SpaceSubdomain { address: "Alpha" }
        );
        // Multi-label prefixes, invalid labels, and unrelated hosts are rejected.
        for host in [
            "a.b.neha.example",
            "-team.neha.example",
            "team-.neha.example",
            ".neha.example",
            "fakeneha.example",
            "other.example",
            "",
        ] {
            assert_eq!(
                classify_request(topology, host, "/api/me"),
                RequestTarget::UnknownHost,
                "{host:?}"
            );
        }
        assert_eq!(
            classify_request(topology, "10.42.0.9", "/readyz"),
            RequestTarget::Probe { readiness: true }
        );
        assert_eq!(
            classify_request(topology, "gateway.internal", "/internal/spaces/id/wake"),
            RequestTarget::Internal
        );
    }

    #[test]
    fn valid_subdomain_label_enforces_dns_label_bounds() {
        let max_label = "a".repeat(63);
        let too_long = "a".repeat(64);
        for valid in ["a", "team-1", "a--b", "Alpha9", max_label.as_str()] {
            assert!(valid_subdomain_label(valid), "{valid:?}");
        }
        for invalid in [
            "",
            "-a",
            "a-",
            "-",
            "a.b",
            "a_b",
            "a b",
            "日本語",
            too_long.as_str(),
        ] {
            assert!(!valid_subdomain_label(invalid), "{invalid:?}");
        }
    }

    #[test]
    fn is_ip_authority_accepts_rfc_9110_ip_literals_and_rejects_invalid_forms() {
        for accepted in [
            "127.0.0.1",
            "10.42.0.9:7337",
            "[::1]",
            "[::1]:7337",
            "[2001:db8::1]:443",
        ] {
            assert!(is_ip_authority(accepted), "{accepted:?}");
        }
        for rejected in [
            "",
            "::1",
            "2001:db8::1",
            "[10.42.0.9]",
            "[10.42.0.9]:7337",
            "10.42.0.9:0",
            "[::1]:0",
            "10.42.0.9:65536",
            "10.42.0.9:abc",
            "user@10.42.0.9",
            "user@[::1]:7337",
            "[::1]extra",
            "[::1",
            "neha.example",
            "neha.example:7337",
        ] {
            assert!(!is_ip_authority(rejected), "{rejected:?}");
        }
    }

    #[test]
    fn cross_runtime_parity_fixture_matches_routing_rules() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/cross-runtime-parity.json"))
                .expect("cross-runtime parity fixture must be valid JSON");

        let console_paths = fixture["console_paths"]
            .as_array()
            .expect("console_paths array");
        assert!(!console_paths.is_empty());
        for entry in console_paths {
            let path = entry["path"].as_str().expect("console path string");
            let expected = entry["is_console"].as_bool().expect("is_console bool");
            assert_eq!(
                is_console_path(path),
                expected,
                "console_paths mismatch for {path:?}"
            );
        }

        let subdomain_labels = fixture["subdomain_labels"]
            .as_array()
            .expect("subdomain_labels array");
        assert!(!subdomain_labels.is_empty());
        for entry in subdomain_labels {
            let label = entry["label"].as_str().expect("label string");
            let expected = entry["valid"].as_bool().expect("valid bool");
            assert_eq!(
                valid_subdomain_label(label),
                expected,
                "subdomain_labels mismatch for {label:?}"
            );
            let host = format!("{label}.neha.example");
            let target = classify_request(
                RoutingTopology::Subdomain {
                    domain: "neha.example",
                },
                &host,
                "/",
            );
            assert_eq!(
                matches!(target, RequestTarget::SpaceSubdomain { .. }),
                expected,
                "classify_request subdomain mismatch for {host:?}"
            );
        }
    }

    #[test]
    fn normalize_custom_space_host_enforces_dns_and_disjoint_namespace_rules() {
        assert_eq!(
            super::normalize_custom_space_host(
                "  Team.Corp.EXAMPLE. ",
                "neha.corp.example",
                Some("pages.corp.example"),
            )
            .unwrap(),
            "team.corp.example"
        );
        assert_eq!(
            super::normalize_custom_space_host("ai.partner.example", "neha.example.com", None)
                .unwrap(),
            "ai.partner.example"
        );

        for invalid in [
            "",
            "   ",
            "https://team.corp.example",
            "team.corp.example:8443",
            "team.corp.example/path",
            "team.corp.example?a=1",
            "team.corp.example#frag",
            "user@team.corp.example",
            "singlelabel",
            "localhost",
            "team.localhost",
            "127.0.0.1",
            "192.168.1.10",
            "1.2.3.4",
            "[::1]",
            "neha.corp.example",
            "team.neha.corp.example",
            "a.b.neha.corp.example",
            "pages.corp.example",
            "bad_label.example.com",
            "-leading.example.com",
            "trailing-.example.com",
            "a..b.example.com",
        ] {
            assert!(
                super::normalize_custom_space_host(
                    invalid,
                    "neha.corp.example",
                    Some("pages.corp.example"),
                )
                .is_err(),
                "expected invalid custom host to be refused: {invalid:?}"
            );
        }
    }

    #[test]
    fn custom_relay_url_accepts_an_origin_or_the_push_relay_path() {
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com/"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com/api/push-relay/"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com:8443"),
            Some("https://relay.example.com:8443/api/push-relay".to_owned())
        );
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com:443/api/push-relay"),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(normalize_custom_relay_url("http://relay.example.com"), None);
        assert_eq!(
            normalize_custom_relay_url("https://relay.example.com/other"),
            None
        );
        assert_eq!(normalize_custom_relay_url(""), None);
        assert_eq!(
            normalize_custom_relay_url("https://user:pass@relay.example.com"),
            None
        );
    }
}
