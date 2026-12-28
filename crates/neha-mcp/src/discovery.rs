//! Reading what a remote MCP server says about itself, before it is installed.
//!
//! An Admin pastes one MCP server URL and the preview names what the server
//! is, describes it, and offers an icon. This module gathers that from three
//! places, best effort and in order:
//!
//! 1. The MCP `initialize` handshake: its `serverInfo`, the server's public
//!    tools while it answers anonymously, and — when it refuses the anonymous
//!    handshake with `401` or `403` — the RFC 9728 protected resource metadata
//!    that names the sign-in.
//! 2. `/.well-known/mcp/server-card.json` on the server's origin: the name,
//!    description, version, website, and icons it publishes there.
//! 3. The homepage of the endpoint's registrable domain (`eTLD+1`), only when
//!    a name, description, or icon is still missing: its `<title>`, meta
//!    description, and icon link.
//!
//! Every outbound request obeys the deployment's [`SecurityPolicy`]: the
//! address is checked before a connection, `apply_outbound_policy` installs
//! the deployment's DNS filter or proxy, no request follows a redirect, and
//! each request has a four second timeout with each enrichment stage bounded to
//! a four second budget of its own. Server cards and protected resource
//! metadata are read up to [`MAX_SERVER_CARD_BYTES`], homepages up to
//! [`MAX_HOMEPAGE_BYTES`], and icons up to [`MAX_ICON_BYTES`].
//!
//! A probe failure never blocks an install: an unreachable server, a server
//! that answers no metadata, or a server that answers a hostile icon still
//! yields a [`RemoteMcpDetails`] whose `name` is derived from the endpoint's
//! host. Only an address the Space may not probe (not HTTPS, carrying
//! credentials, a query, or a fragment, or outside the deployment's outbound
//! policy) is an error.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::Url;
use serde_json::Value;

use crate::SecurityPolicy;
use crate::host_suffix::{
    local_host, public_suffix_len, registrable_domain, site_of, valid_domain,
};
use crate::mcp::oauth::{canonical_identifier, protected_resource_metadata_urls};
use crate::mcp::{McpClient, McpError, McpTool, ServerInfo};
use crate::net::{
    EgressResolver, apply_outbound_policy, endpoint_is_allowed, find_policy_error, public_address,
    url_is_loopback,
};
use crate::plugins::{AssetMediaType, MAX_SYNTHESIZED_PLUGIN_NAME_BYTES, safe_icon};

/// How long one discovery request, and one discovery stage, may take.
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(4);
/// The most bytes the server card at `/.well-known/mcp/server-card.json` may carry.
pub const MAX_SERVER_CARD_BYTES: u64 = 64 * 1024;
/// The most bytes the RFC 9728 protected resource metadata may carry.
pub const MAX_PROTECTED_RESOURCE_BYTES: u64 = 64 * 1024;
/// The most bytes one homepage may carry.
pub const MAX_HOMEPAGE_BYTES: u64 = 256 * 1024;
/// The most bytes one icon may carry.
pub const MAX_ICON_BYTES: u64 = 128 * 1024;
/// The most tool summaries one probe keeps.
pub const MAX_TOOLS: usize = 100;
/// The most icons one probe tries to fetch.
const MAX_ICON_CANDIDATES: usize = 4;
/// The most redirects a homepage fetch follows, each on the same site.
const MAX_HOMEPAGE_REDIRECTS: usize = 2;
/// The most characters one title may carry.
pub const MAX_TITLE_CHARS: usize = 120;
/// The most characters one description may carry.
pub const MAX_DESCRIPTION_CHARS: usize = 500;
/// The most characters one version may carry.
pub const MAX_VERSION_CHARS: usize = 64;
/// The most bytes one icon's name may carry.
pub const MAX_TOOL_NAME_CHARS: usize = 128;
/// The most characters one tool description may carry.
pub const MAX_TOOL_DESCRIPTION_CHARS: usize = 200;
/// The most bytes a derived name may carry.
///
/// Synthesis turns a plugin name into the MCP server name `<name>-mcp`, which
/// the record admits up to 32 bytes; [`MAX_SYNTHESIZED_PLUGIN_NAME_BYTES`] is
/// the room left over, so a name discovery derives always installs.
pub const MAX_NAME_BYTES: usize = MAX_SYNTHESIZED_PLUGIN_NAME_BYTES;
/// The most characters of a server-supplied name before it is cleaned.
const MAX_NAME_SOURCE_CHARS: usize = 200;
/// The most bytes a link or icon address may carry.
const MAX_URL_BYTES: usize = 2048;

/// One public tool a remote server lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteTool {
    /// The tool's original name, clipped.
    pub name: String,
    /// What the tool does, clipped; empty when the server declares none.
    pub description: String,
}

/// One validated icon a remote server or its homepage offers.
///
/// The bytes are the icon's own; the client renders them as an image from
/// these bytes and media type, never by inlining an SVG document into the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteIcon {
    /// The media type the bytes were validated as.
    pub media_type: AssetMediaType,
    /// The icon's bytes, at most [`MAX_ICON_BYTES`].
    pub bytes: Vec<u8>,
}

/// What one remote MCP probe learned about a server.
///
/// The value is always usable: `name` is a clean, lowercase, plugin-name-safe
/// identifier derived from the server's own name or the endpoint's host, and
/// every optional field is `None` when nothing trustworthy said otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteMcpDetails {
    /// A plugin-name-safe identifier: 1 to [`MAX_NAME_BYTES`] bytes of
    /// lowercase ASCII letters, digits, and `-`, starting and ending with a
    /// letter or digit. It comes from the server's declared name, the server
    /// card's name, the homepage title, or the endpoint's host, in that order.
    pub name: String,
    /// The display title the server or homepage states, when it states one.
    pub title: Option<String>,
    /// The server version the handshake or server card states, when it does.
    pub version: Option<String>,
    /// The description the server, server card, or homepage states, clipped.
    pub description: Option<String>,
    /// The server's website from the handshake or server card, when valid.
    pub website_url: Option<String>,
    /// The first icon candidate that fetched and validated, when one did.
    pub icon: Option<RemoteIcon>,
    /// Up to [`MAX_TOOLS`] public tool summaries, in the server's order.
    pub tools: Vec<RemoteTool>,
    /// Whether the server refused the anonymous handshake or tool listing
    /// with `401` or `403`.
    pub auth_required: bool,
    /// The RFC 9728 protected resource's `resource_name`, when the server
    /// published valid metadata after refusing the anonymous handshake.
    pub resource_name: Option<String>,
    /// The RFC 9728 protected resource's `resource_documentation`, when valid.
    pub resource_documentation: Option<String>,
    /// Whether `/.well-known/mcp/server-card.json` answered a JSON object.
    pub server_card_found: bool,
    /// The host of the probed MCP endpoint, as the URL parser spells it.
    pub source_host: String,
}

/// Why an address could not even be probed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DiscoveryError {
    /// The text is not one MCP endpoint address a Space may call.
    #[error(
        "the MCP server URL must be an https:// address, or http:// on a loopback address, with \
         no credentials, query, or fragment"
    )]
    InvalidUrl,
    /// The deployment's outbound policy refuses the address.
    #[error("the MCP server address is not allowed by the deployment's outbound policy")]
    PolicyRefused,
    /// The HTTP client for the probe could not be built.
    #[error("the discovery HTTP client could not be built")]
    ClientUnavailable,
}

/// Caller options controlling which derived endpoints discovery may contact.
#[derive(Clone, Copy, Debug)]
pub struct DiscoveryOptions<'a> {
    /// Deployment's MCP domain allowlist (`allowed_mcp_domains`). Empty means unrestricted.
    pub allowed_domains: &'a [String],
    /// Whether discovery should fetch remote icon candidates.
    pub fetch_icon: bool,
}

impl Default for DiscoveryOptions<'_> {
    fn default() -> Self {
        Self {
            allowed_domains: &[],
            fetch_icon: true,
        }
    }
}

/// Reads what one remote MCP server says about itself.
///
/// The probe is best effort: an unreachable server, a timeout, or a malformed
/// answer still returns a usable [`RemoteMcpDetails`] with a name derived from
/// the endpoint's host. Only an address outside the transport rule or the
/// deployment's [`SecurityPolicy`] returns an error.
///
/// # Errors
///
/// Returns [`DiscoveryError::InvalidUrl`] when `url` is not an HTTPS URL (or
/// HTTP on loopback) without credentials, query, or fragment, and
/// [`DiscoveryError::PolicyRefused`] when the deployment's outbound policy
/// refuses the endpoint.
pub async fn read_remote_mcp_details(
    url: &str,
    security: &SecurityPolicy,
    options: DiscoveryOptions<'_>,
) -> Result<RemoteMcpDetails, DiscoveryError> {
    read_details_within(url, security, options, DISCOVERY_TIMEOUT).await
}

/// Reads one server's details with a caller-chosen request and stage timeout.
async fn read_details_within(
    url: &str,
    security: &SecurityPolicy,
    options: DiscoveryOptions<'_>,
    timeout: Duration,
) -> Result<RemoteMcpDetails, DiscoveryError> {
    let text = url.trim();
    if !neha::record::McpServerAdded::valid_url(text) {
        return Err(DiscoveryError::InvalidUrl);
    }
    let address = Url::parse(text).map_err(|_| DiscoveryError::InvalidUrl)?;
    if !addressable(&address) || address.query().is_some() || address.fragment().is_some() {
        return Err(DiscoveryError::InvalidUrl);
    }
    if !endpoint_is_allowed(security, address.host_str().unwrap_or_default(), false)
        || !neha::config::mcp_url_matches_allowed_domains(address.as_str(), options.allowed_domains)
    {
        return Err(DiscoveryError::PolicyRefused);
    }

    let http = discovery_client(security, timeout)?;
    // A public endpoint's documents may name further addresses. Those are
    // fetched with public-only DNS resolution even when the deployment allows
    // private endpoints for operator-configured servers; a loopback endpoint
    // keeps its local mock servers. A configured proxy still goes through the
    // shared pre-flight resolution check in `fetch`.
    let public_http = discovery_public_client(security, timeout)?;
    let endpoint_loopback = url_is_loopback(&address);
    let derived_http = if endpoint_loopback {
        &http
    } else {
        &public_http
    };
    let derived_public = !endpoint_loopback;
    let mut client = McpClient::new(text, None, security.clone())
        .map_err(|_| DiscoveryError::InvalidUrl)?
        .with_timeout(timeout);

    // The protocol probe and the server card target the same origin the caller
    // explicitly entered, which already passed `endpoint_is_allowed` and the
    // MCP client's outbound policy. They therefore share `http` (public-only
    // DNS when `!allow_private_endpoints`, and private LAN access when the
    // deployment explicitly allows private endpoints). Derived addresses
    // returned by the server (icons, homepages, redirects) still use
    // `derived_http` / `public_http` so a remote server cannot pivot to
    // loopback or private services.
    let (probe, card) = futures_util::future::join(
        probe_mcp(&mut client, &http, &address, text, security, timeout),
        // The card is an enrichment stage of its own, so its request shares
        // the same stage budget as the handshake.
        async {
            tokio::time::timeout(timeout, probe_server_card(&http, &address, security))
                .await
                .unwrap_or(None)
        },
    )
    .await;

    let mut enrichment = Enrichment::default();
    if let Some(info) = &probe.server_info {
        merge_server_info(&mut enrichment, info, &address);
    }
    let server_card_found = card.is_some();
    if let Some(card) = card {
        enrichment.fill_from(card);
    }

    // The icons the server declared are tried first; the homepage is read only
    // while a name, description, or usable icon is still missing.
    let mut icon = if !options.fetch_icon || enrichment.icon_urls.is_empty() {
        None
    } else {
        tokio::time::timeout(
            timeout,
            fetch_first_icon(
                derived_http,
                &enrichment.icon_urls,
                security,
                options.allowed_domains,
                derived_public,
            ),
        )
        .await
        .unwrap_or_default()
    };
    let homepage_gap = enrichment.name.is_none()
        || enrichment.description.is_none()
        || (options.fetch_icon && icon.is_none());
    if homepage_gap
        && let Some(homepage) = homepage_for(&address)
        && neha::config::mcp_url_matches_allowed_domains(homepage.as_str(), options.allowed_domains)
        && let Ok(Some(page)) = tokio::time::timeout(
            timeout,
            read_homepage(&public_http, &homepage, security, options.allowed_domains),
        )
        .await
    {
        let HomepageMetadata {
            title,
            description,
            icon_urls,
        } = page;
        if enrichment.name.is_none() {
            enrichment.name = title.clone();
        }
        if enrichment.title.is_none() {
            enrichment.title = title;
        }
        if enrichment.description.is_none() {
            enrichment.description = description;
        }
        if options.fetch_icon
            && icon.is_none()
            && !icon_urls.is_empty()
            && let Ok(found) = tokio::time::timeout(
                timeout,
                fetch_first_icon(
                    &public_http,
                    &icon_urls,
                    security,
                    options.allowed_domains,
                    true,
                ),
            )
            .await
        {
            icon = found;
        }
    }

    let source_host = address.host_str().unwrap_or_default().to_owned();
    let name = enrichment
        .name
        .as_deref()
        .and_then(sanitize_plugin_name)
        .unwrap_or_else(|| default_name_for_host(&source_host));

    Ok(RemoteMcpDetails {
        name,
        title: enrichment.title,
        version: enrichment.version,
        description: enrichment.description,
        website_url: enrichment.website_url,
        icon,
        tools: probe.tools,
        auth_required: probe.auth_required,
        resource_name: probe.resource_name,
        resource_documentation: probe.resource_documentation,
        server_card_found,
        source_host,
    })
}

/// Everything the probe collected about one server's name and presentation.
#[derive(Default)]
struct Enrichment {
    /// The name a server stated, before it is made plugin-name-safe.
    name: Option<String>,
    /// The display title.
    title: Option<String>,
    /// The server version.
    version: Option<String>,
    /// The description, clipped.
    description: Option<String>,
    /// A validated website link.
    website_url: Option<String>,
    /// Icon addresses in preference order.
    icon_urls: Vec<Url>,
}

impl Enrichment {
    /// Fills this enrichment's gaps from another source, keeping its own
    /// values where it has them.
    fn fill_from(&mut self, other: Self) {
        self.name = self.name.take().or(other.name);
        self.title = self.title.take().or(other.title);
        self.version = self.version.take().or(other.version);
        self.description = self.description.take().or(other.description);
        self.website_url = self.website_url.take().or(other.website_url);
        self.icon_urls.extend(other.icon_urls);
    }
}

/// What the MCP handshake and anonymous tool listing answered.
#[derive(Default)]
struct McpProbe {
    /// The handshake's `serverInfo`.
    server_info: Option<ServerInfo>,
    /// The public tool summaries.
    tools: Vec<RemoteTool>,
    /// Whether the server refused the anonymous access with `401` or `403`.
    auth_required: bool,
    /// The protected resource metadata's `resource_name`.
    resource_name: Option<String>,
    /// The protected resource metadata's `resource_documentation`.
    resource_documentation: Option<String>,
}

/// Probes the MCP server's handshake, tools, and authorization advertisement.
///
/// The handshake and every tool page are one stage under one timeout: a slow
/// or paginating server cannot multiply its per-request timeout across the
/// pages and hold the preview for tens of seconds. Whatever the handshake
/// already reported survives a stage timeout.
async fn probe_mcp(
    client: &mut McpClient,
    http: &reqwest::Client,
    address: &Url,
    endpoint_text: &str,
    security: &SecurityPolicy,
    timeout: Duration,
) -> McpProbe {
    let mut probe = McpProbe::default();
    let stage = async {
        match client.open_details().await {
            Ok(open) => {
                probe.server_info = Some(open.server_info.clone());
                if open.tools_supported {
                    match client.tools().await {
                        Ok(tools) => probe.tools = summarize_tools(tools),
                        Err(McpError::NotConnected { status }) if is_auth_status(status) => {
                            probe.auth_required = true;
                        }
                        Err(_) => {}
                    }
                }
            }
            Err(McpError::NotConnected { status }) if is_auth_status(status) => {
                probe.auth_required = true;
            }
            Err(_) => {}
        }
    };
    let _ = tokio::time::timeout(timeout, stage).await;

    if probe.auth_required
        && let Ok(Some(metadata)) = tokio::time::timeout(
            timeout,
            read_protected_resource(http, address, endpoint_text, security),
        )
        .await
    {
        probe.resource_name = metadata.resource_name;
        probe.resource_documentation = metadata.resource_documentation;
    }

    probe
}

/// Whether an HTTP status says the server requires a credential.
fn is_auth_status(status: u16) -> bool {
    matches!(status, 401 | 403)
}

/// Turns the server's tools into bounded public summaries.
fn summarize_tools(tools: Vec<McpTool>) -> Vec<RemoteTool> {
    tools
        .into_iter()
        .filter(|tool| tool.model_visible || tool.app_visible)
        .take(MAX_TOOLS)
        .filter_map(|tool| {
            let name = clean_display(&tool.name, MAX_TOOL_NAME_CHARS)?;
            let description =
                clean_display(&tool.description, MAX_TOOL_DESCRIPTION_CHARS).unwrap_or_default();
            Some(RemoteTool { name, description })
        })
        .collect()
}

/// Merges the handshake's `serverInfo` into the enrichment.
fn merge_server_info(enrichment: &mut Enrichment, info: &ServerInfo, endpoint: &Url) {
    enrichment.name = clean_display(&info.name, MAX_NAME_SOURCE_CHARS);
    enrichment.title = info
        .title
        .as_deref()
        .and_then(|title| clean_display(title, MAX_TITLE_CHARS));
    enrichment.version = info
        .version
        .as_deref()
        .and_then(|version| clean_display(version, MAX_VERSION_CHARS));
    enrichment.description = info
        .description
        .as_deref()
        .and_then(|description| clean_display(description, MAX_DESCRIPTION_CHARS));
    enrichment.website_url = info.website_url.as_deref().and_then(safe_link_url);
    for icon in &info.icons {
        if enrichment.icon_urls.len() >= MAX_ICON_CANDIDATES {
            break;
        }
        if let Some(address) = resolve_icon_url(&icon.src, endpoint) {
            enrichment.icon_urls.push(address);
        }
    }
}

/// The RFC 9728 protected resource metadata one resource publishes.
struct ProtectedResource {
    /// The resource's human-readable name.
    resource_name: Option<String>,
    /// The resource's documentation link.
    resource_documentation: Option<String>,
}

/// Reads and validates the RFC 9728 protected resource metadata.
///
/// The path-scoped document is read first; the origin-root document is tried
/// only when the path-scoped address definitely answered `404`. A timeout,
/// policy refusal, non-404 status, malformed document, or a document that does
/// not name this exact resource ends the read without masking the failure at
/// another address.
///
/// The document counts only when it names this exact resource — spelled the
/// way the caller wrote the endpoint, without forcing or dropping a trailing
/// slash — and at least one authorization server whose address obeys the
/// transport and outbound policy. Anything else is no advertisement: the probe
/// still reports that a sign-in is required, without quoting a document that
/// does not describe this server.
async fn read_protected_resource(
    client: &reqwest::Client,
    endpoint: &Url,
    endpoint_text: &str,
    security: &SecurityPolicy,
) -> Option<ProtectedResource> {
    let metadata_urls = protected_resource_metadata_urls(endpoint).ok()?;
    let resource = canonical_identifier(endpoint_text, endpoint);
    let mut fetched = None;
    for (position, metadata_url) in metadata_urls.iter().enumerate() {
        match fetch(
            client,
            metadata_url,
            MAX_PROTECTED_RESOURCE_BYTES,
            security,
            false,
        )
        .await
        {
            Ok(answer) => {
                fetched = Some(answer);
                break;
            }
            // Only a definite 404 at the path-scoped document says the
            // origin-root document is the one this server publishes.
            Err(FetchFailure::Status(404)) if position + 1 < metadata_urls.len() => continue,
            Err(_) => return None,
        }
    }
    let fetched = fetched?;
    let document: Value = serde_json::from_slice(&fetched.body).ok()?;
    let object = document.as_object()?;

    let advertised = object.get("resource")?.as_str()?;
    if advertised != resource {
        return None;
    }
    let servers = object.get("authorization_servers")?.as_array()?;
    if servers.is_empty() {
        return None;
    }
    for server in servers {
        let text = server.as_str()?;
        let address = Url::parse(text).ok()?;
        if !addressable(&address) || address.query().is_some() || address.fragment().is_some() {
            return None;
        }
        if !endpoint_is_allowed(security, address.host_str().unwrap_or_default(), false) {
            return None;
        }
    }

    Some(ProtectedResource {
        resource_name: object
            .get("resource_name")
            .and_then(Value::as_str)
            .and_then(|name| clean_display(name, MAX_TITLE_CHARS)),
        resource_documentation: object
            .get("resource_documentation")
            .and_then(Value::as_str)
            .and_then(safe_link_url),
    })
}

/// Reads the origin's `/.well-known/mcp/server-card.json`, best effort.
async fn probe_server_card(
    client: &reqwest::Client,
    endpoint: &Url,
    security: &SecurityPolicy,
) -> Option<Enrichment> {
    let mut card_url = endpoint.clone();
    card_url.set_path("/.well-known/mcp/server-card.json");
    card_url.set_query(None);
    card_url.set_fragment(None);
    let fetched = fetch(client, &card_url, MAX_SERVER_CARD_BYTES, security, false)
        .await
        .ok()?;
    let document: Value = serde_json::from_slice(&fetched.body).ok()?;
    let object = document.as_object()?;

    Some(parse_server_card(object, &card_url))
}

/// Reads what one server card says, tolerating unknown fields and either the
/// top-level or a nested `serverInfo`/`server` object.
fn parse_server_card(object: &serde_json::Map<String, Value>, card_url: &Url) -> Enrichment {
    let nested = object
        .get("serverInfo")
        .or_else(|| object.get("server"))
        .and_then(Value::as_object);
    let text = |names: &[&str]| card_text(object, nested, names);

    let mut enrichment = Enrichment {
        name: text(&["name"]).and_then(|name| clean_display(name, MAX_NAME_SOURCE_CHARS)),
        title: text(&["title"]).and_then(|title| clean_display(title, MAX_TITLE_CHARS)),
        version: text(&["version"]).and_then(|version| clean_display(version, MAX_VERSION_CHARS)),
        description: text(&["description"])
            .and_then(|description| clean_display(description, MAX_DESCRIPTION_CHARS)),
        website_url: text(&["websiteUrl", "website_url", "homepage", "website"])
            .and_then(safe_link_url),
        icon_urls: Vec::new(),
    };

    let mut icons: Vec<&Value> = Vec::new();
    for source in [
        nested.and_then(|info| info.get("icons")),
        object.get("icons"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(array) = source.as_array() {
            icons.extend(array.iter());
        }
    }
    for source in [nested.and_then(|info| info.get("icon")), object.get("icon")]
        .into_iter()
        .flatten()
    {
        icons.push(source);
    }
    for value in icons {
        if enrichment.icon_urls.len() >= MAX_ICON_CANDIDATES * 2 {
            break;
        }
        let src = match value {
            Value::String(src) => Some(src.as_str()),
            Value::Object(icon) => icon
                .get("src")
                .or_else(|| icon.get("url"))
                .or_else(|| icon.get("href"))
                .and_then(Value::as_str),
            _ => None,
        };
        if let Some(address) = src.and_then(|src| resolve_icon_url(src, card_url)) {
            enrichment.icon_urls.push(address);
        }
    }

    enrichment
}

/// Reads one text field from a server card's nested object or top level.
fn card_text<'a>(
    object: &'a serde_json::Map<String, Value>,
    nested: Option<&'a serde_json::Map<String, Value>>,
    names: &[&str],
) -> Option<&'a str> {
    names.iter().find_map(|name| {
        nested
            .and_then(|info| info.get(*name))
            .and_then(Value::as_str)
            .or_else(|| object.get(*name).and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// What one fetched homepage states.
#[derive(Default)]
struct HomepageMetadata {
    /// The `<title>` text.
    title: Option<String>,
    /// The meta description, preferring `name="description"` over `og:description`.
    description: Option<String>,
    /// Icon link addresses in preference order.
    icon_urls: Vec<Url>,
}

/// The homepage of the endpoint's registrable domain, when it has one.
///
/// A loopback or IP endpoint has no registrable domain, so it gets no homepage
/// probe. The homepage is always HTTPS: the endpoint's own transport may be
/// loopback HTTP, but a public site is read over its certificate.
fn homepage_for(endpoint: &Url) -> Option<Url> {
    if endpoint.scheme() != "https" {
        return None;
    }
    let domain = registrable_domain(endpoint.host_str()?)?;
    Url::parse(&format!("https://{domain}/")).ok()
}

/// Fetches one homepage and its metadata, following at most
/// [`MAX_HOMEPAGE_REDIRECTS`] redirects that stay on the same registrable
/// domain.
async fn read_homepage(
    client: &reqwest::Client,
    start: &Url,
    security: &SecurityPolicy,
    allowed_domains: &[String],
) -> Option<HomepageMetadata> {
    if !neha::config::mcp_url_matches_allowed_domains(start.as_str(), allowed_domains) {
        return None;
    }
    let site = site_of(start.host_str()?)?;
    // A real homepage is always a public site and must resolve publicly; a
    // loopback homepage is the local test/local-site case and keeps its local
    // server.
    let require_public = !url_is_loopback(start);
    let mut current = start.clone();
    let mut redirects = 0_usize;
    loop {
        let fetched = fetch(
            client,
            &current,
            MAX_HOMEPAGE_BYTES,
            security,
            require_public,
        )
        .await
        .ok()?;
        if (300..400).contains(&fetched.status) {
            let location = fetched.location?;
            if redirects >= MAX_HOMEPAGE_REDIRECTS {
                return None;
            }
            let next = current.join(&location).ok()?;
            if !homepage_redirect_permitted(&next, current.scheme(), &site, allowed_domains) {
                return None;
            }
            redirects = redirects.saturating_add(1);
            current = next;
            continue;
        }
        let html = String::from_utf8_lossy(&fetched.body);
        return Some(parse_homepage(&html, &current));
    }
}

/// Whether a homepage redirect obeys both the same-site transport rule and the
/// deployment's MCP domain allowlist.
fn homepage_redirect_permitted(
    next: &Url,
    base_scheme: &str,
    site: &str,
    allowed_domains: &[String],
) -> bool {
    homepage_redirect_allowed(next, base_scheme, site)
        && neha::config::mcp_url_matches_allowed_domains(next.as_str(), allowed_domains)
}

/// Whether a homepage redirect stays on the same site and transport rule.
///
/// An HTTPS homepage never redirects to HTTP. A redirect from a public site
/// never lands on the Space's own machine or a local-only name, and a public
/// homepage stays on the default HTTPS port; a loopback page is a test or
/// local site and keeps its own port.
fn homepage_redirect_allowed(next: &Url, base_scheme: &str, site: &str) -> bool {
    if !addressable(next) {
        return false;
    }
    if base_scheme == "https" && next.scheme() != "https" {
        return false;
    }
    if !site_is_loopback(site) && host_is_local(next) {
        return false;
    }
    if next.scheme() == "https" && next.port_or_known_default() != Some(443) {
        return false;
    }
    matches!(site_of(next.host_str().unwrap_or_default()), Some(target) if target == site)
}

/// Whether a site name is the local machine: `localhost` or a loopback IP.
fn site_is_loopback(site: &str) -> bool {
    site.eq_ignore_ascii_case("localhost")
        || site
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Whether a URL points at the local machine or a local-only name.
fn host_is_local(url: &Url) -> bool {
    url_is_loopback(url)
        || url
            .host_str()
            .is_some_and(|host| local_host(host.trim_end_matches('.')))
}

/// Fetches the first icon candidate that returns a valid image.
async fn fetch_first_icon(
    client: &reqwest::Client,
    candidates: &[Url],
    security: &SecurityPolicy,
    allowed_domains: &[String],
    require_public: bool,
) -> Option<RemoteIcon> {
    for candidate in candidates.iter().take(MAX_ICON_CANDIDATES) {
        if !neha::config::mcp_url_matches_allowed_domains(candidate.as_str(), allowed_domains) {
            continue;
        }
        let Ok(fetched) = fetch(client, candidate, MAX_ICON_BYTES, security, require_public).await
        else {
            continue;
        };
        if let Some(media_type) = safe_icon(&fetched.body) {
            return Some(RemoteIcon {
                media_type,
                bytes: fetched.body,
            });
        }
    }

    None
}

/// Scans one page for its title, meta description, and icon links.
///
/// The scanner is a bounded, case-insensitive hand-written pass over the page:
/// a tag ends at its `>` outside quotes, attribute values keep their case, and
/// entities in a title or description are decoded. A page larger than
/// [`MAX_HOMEPAGE_BYTES`] never reaches it.
fn parse_homepage(html: &str, page_url: &Url) -> HomepageMetadata {
    // ASCII folding keeps every byte position, so the tags found in the folded
    // copy slice the original text at the same offsets.
    let lower = html.to_ascii_lowercase();
    let mut title = None;
    let mut description = None;
    let mut og_description = None;
    let mut icons: Vec<Url> = Vec::new();
    let mut apple_icons: Vec<Url> = Vec::new();
    let mut cursor = 0_usize;

    while cursor < lower.len() {
        let Some(offset) = lower[cursor..].find('<') else {
            break;
        };
        let start = cursor + offset;
        let after_lt = start + 1;
        if after_lt >= lower.len() {
            break;
        }
        if matches!(lower.as_bytes()[after_lt], b'!' | b'?' | b'/') {
            cursor = after_lt;
            continue;
        }
        let name_start = after_lt;
        let mut name_end = name_start;
        while name_end < lower.len() && lower.as_bytes()[name_end].is_ascii_alphanumeric() {
            name_end += 1;
        }
        let tag = &lower[name_start..name_end];
        let tag_end = find_tag_end(&lower, name_end);
        if tag_end >= lower.len() {
            break;
        }
        let raw_attributes = &html[name_end..tag_end];

        match tag {
            "title" if title.is_none() => {
                let content_start = tag_end + 1;
                if let Some(close_offset) = lower[content_start..].find("</title") {
                    let raw = &html[content_start..content_start + close_offset];
                    title = clean_display(&decode_entities(raw), MAX_TITLE_CHARS);
                }
            }
            "meta" => {
                let attributes = parse_attributes(raw_attributes);
                let value = |name: &str| {
                    attributes
                        .iter()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.as_str())
                };
                let Some(key) = value("name").or_else(|| value("property")) else {
                    cursor = tag_end + 1;
                    continue;
                };
                let Some(content) = value("content") else {
                    cursor = tag_end + 1;
                    continue;
                };
                match key.trim().to_ascii_lowercase().as_str() {
                    "description" if description.is_none() => {
                        description =
                            clean_display(&decode_entities(content), MAX_DESCRIPTION_CHARS);
                    }
                    "og:description" if og_description.is_none() => {
                        og_description =
                            clean_display(&decode_entities(content), MAX_DESCRIPTION_CHARS);
                    }
                    _ => {}
                }
            }
            "link" => {
                let attributes = parse_attributes(raw_attributes);
                let value = |name: &str| {
                    attributes
                        .iter()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.as_str())
                };
                let rel = value("rel").unwrap_or_default().to_ascii_lowercase();
                let is_apple = rel
                    .split_whitespace()
                    .any(|token| token.starts_with("apple-touch-icon"));
                let is_icon = rel.split_whitespace().any(|token| token == "icon");
                if (is_icon || is_apple)
                    && let Some(address) =
                        value("href").and_then(|href| resolve_icon_url(href, page_url))
                {
                    if is_apple {
                        apple_icons.push(address);
                    } else {
                        icons.push(address);
                    }
                }
            }
            _ => {}
        }
        cursor = tag_end + 1;
    }

    icons.extend(apple_icons);
    HomepageMetadata {
        title,
        description: description.or(og_description),
        icon_urls: icons,
    }
}

/// Finds the `>` that ends one tag, skipping quoted attribute values.
fn find_tag_end(lower: &str, from: usize) -> usize {
    let bytes = lower.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = from;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(open) => {
                if byte == open {
                    quote = None;
                }
            }
            None => {
                if byte == b'"' || byte == b'\'' {
                    quote = Some(byte);
                } else if byte == b'>' {
                    return index;
                }
            }
        }
        index += 1;
    }
    lower.len()
}

/// Reads the attributes of one tag: lowercase names and original-case values.
fn parse_attributes(raw: &str) -> Vec<(String, String)> {
    let bytes = raw.as_bytes();
    let mut attributes = Vec::new();
    let mut index = 0_usize;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'/') {
            index += 1;
        }
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'/' | b'>')
        {
            index += 1;
        }
        if name_start == index {
            index += 1;
            continue;
        }
        let name = raw[name_start..index].to_ascii_lowercase();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let value = if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() && matches!(bytes[index], b'"' | b'\'') {
                let quote = bytes[index];
                index += 1;
                let value_start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                let value = raw[value_start..index].to_owned();
                if index < bytes.len() {
                    index += 1;
                }
                value
            } else {
                let value_start = index;
                while index < bytes.len()
                    && !bytes[index].is_ascii_whitespace()
                    && bytes[index] != b'>'
                {
                    index += 1;
                }
                raw[value_start..index].to_owned()
            }
        } else {
            String::new()
        };
        if !name.is_empty() {
            attributes.push((name, value));
        }
    }

    attributes
}

/// Decodes the common character references a title or description carries.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find(';').filter(|end| *end > 0 && *end <= 12) else {
            out.push('&');
            rest = after;
            continue;
        };
        if let Some(decoded) = decode_entity(&after[..end]) {
            out.push(decoded);
            rest = &after[end + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Decodes one named or numeric character reference.
fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        "mdash" => Some('—'),
        "ndash" => Some('–'),
        "hellip" => Some('…'),
        _ => {
            if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(decimal) = entity.strip_prefix('#') {
                decimal.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                None
            }
        }
    }
}

/// Clips and flattens one piece of remote display text.
///
/// Control characters and invisible bidi/zero-width format characters are
/// dropped, runs of whitespace become one space, and the text is clipped to
/// `max_chars`; empty text is `None`.
pub(crate) fn clean_display(text: &str, max_chars: usize) -> Option<String> {
    neha::record::clean_display_text(text, max_chars)
}

/// Makes one remote name safe to use as a plugin identifier.
///
/// The result is 1 to [`MAX_NAME_BYTES`] bytes of lowercase ASCII letters,
/// digits, and single hyphens, starting and ending with a letter or digit, or
/// `None` when nothing usable is left.
fn sanitize_plugin_name(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut pending_dash = false;
    for character in raw.chars() {
        let character = character.to_ascii_lowercase();
        if character.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(character);
        } else if !out.is_empty() {
            pending_dash = true;
        }
    }
    let clipped: String = out.chars().take(MAX_NAME_BYTES).collect();
    let clipped = clipped.trim_end_matches('-');
    (!clipped.is_empty()).then(|| clipped.to_owned())
}

/// Names an endpoint's host when the server stated no usable name.
///
/// The label that names the site is preferred (`mcp.draw.io` names `draw`),
/// then the first meaningful host label; a loopback endpoint names
/// `local-mcp` and any other nameless endpoint `remote-mcp`. The answer always
/// satisfies [`sanitize_plugin_name`].
fn default_name_for_host(host: &str) -> String {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return "remote-mcp".to_owned();
    }
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return if address.is_loopback() {
            "local-mcp".to_owned()
        } else {
            "remote-mcp".to_owned()
        };
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return "local-mcp".to_owned();
    }
    if let Some(domain) = registrable_domain(&host) {
        let labels: Vec<&str> = domain.split('.').collect();
        let suffix_len = public_suffix_len(&labels);
        if labels.len() > suffix_len
            && let Some(primary) = sanitize_plugin_name(labels[labels.len() - suffix_len - 1])
        {
            return primary;
        }
    }
    let labels: Vec<&str> = host.split('.').filter(|label| !label.is_empty()).collect();
    let is_service = |label: &&str| {
        matches!(
            *label,
            "mcp" | "www" | "api" | "app" | "server" | "remote" | "mcp-server"
        )
    };
    let start = labels
        .iter()
        .position(|label| !is_service(label))
        .unwrap_or(0);
    let candidate = labels.get(start).copied().unwrap_or_default();
    sanitize_plugin_name(candidate).unwrap_or_else(|| "remote-mcp".to_owned())
}

/// Whether the address obeys the transport rule: HTTPS anywhere, or HTTP on a
/// loopback address, with no credentials.
fn addressable(url: &Url) -> bool {
    let transport = match url.scheme() {
        "https" => url.has_host(),
        "http" => url_is_loopback(url),
        _ => false,
    };

    transport && url.username().is_empty() && url.password().is_none()
}

/// Resolves one icon reference against the document that named it and keeps
/// it only when the result is an address a probe may call.
///
/// Relative references resolve against the endpoint, server card, or homepage
/// that named them; `data:` and other schemes are refused here, before any
/// fetch.
///
/// A document never lets the Space reach a destination the document's own
/// transport does not justify:
///
/// - An HTTPS document never names an HTTP icon, so a public site cannot
///   downgrade the transport.
/// - A document that is not itself on a loopback address never names a
///   loopback address, a private network, a local-only name, or a single-label
///   host, and its HTTPS icons stay on the default port 443.
///
/// A loopback endpoint keeps its own local test servers, including their
/// ports and plain HTTP.
fn resolve_icon_url(src: &str, base: &Url) -> Option<Url> {
    let src = src.trim();
    if src.is_empty() || src.len() > MAX_URL_BYTES {
        return None;
    }
    let joined = base.join(src).ok()?;
    if joined.as_str().len() > MAX_URL_BYTES || !addressable(&joined) {
        return None;
    }
    if base.scheme() == "https" && joined.scheme() != "https" {
        return None;
    }
    if !url_is_loopback(base) {
        if !public_icon_target(&joined) {
            return None;
        }
        if joined.scheme() == "https" && joined.port_or_known_default() != Some(443) {
            return None;
        }
    }

    Some(joined)
}

/// Whether an icon address from a non-loopback document names a public host.
///
/// An IP literal must be globally routable; a name must be a valid public DNS
/// domain of at least two labels and must not be a local-only name
/// (`localhost`, `.local`, `.internal`). This rejects loopback, private,
/// link-local, and metadata addresses before a request is made.
fn public_icon_target(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return public_address(address);
    }
    valid_domain(host) && !url_is_loopback(url)
}

/// Keeps one website or documentation link only when it is a safe HTTPS (or
/// loopback HTTP) URL without credentials.
pub(crate) fn safe_link_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty()
        || text.len() > MAX_URL_BYTES
        || text.chars().any(|character| character.is_control())
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    addressable(&url).then(|| url.to_string())
}

/// Builds the HTTP client every probe request shares.
fn discovery_client(
    security: &SecurityPolicy,
    timeout: Duration,
) -> Result<reqwest::Client, DiscoveryError> {
    let builder = reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        // Ambient proxy environment variables never steer a tenant probe; the
        // deployment's configured proxy is applied below.
        .no_proxy()
        // A redirect could leave the address rule behind; the probe never
        // follows one.
        .redirect(reqwest::redirect::Policy::none());
    apply_outbound_policy(builder, security, false)
        .and_then(reqwest::ClientBuilder::build)
        .map_err(|_| DiscoveryError::ClientUnavailable)
}

/// Why one probe request did not answer with a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FetchFailure {
    /// The deployment's outbound policy refuses the address.
    Policy,
    /// The request did not finish inside the timeout.
    Timeout,
    /// The connection failed or closed without a complete answer.
    Unreachable,
    /// The body is larger than the caller's cap.
    TooLarge,
    /// The server answered a non-success status.
    Status(u16),
}

/// One probe response: a success body, or a redirect status and location.
struct Fetched {
    /// The HTTP status.
    status: u16,
    /// The `Location` header of a redirect answer.
    location: Option<String>,
    /// The body of a success answer, at most the caller's cap.
    body: Vec<u8>,
}

/// Builds the client for addresses derived from a public document.
///
/// It always resolves public addresses only: the deployment's private-endpoint
/// allowance is for servers the Operator/Admin names, not for a host a remote
/// server card, homepage, or icon can choose. A configured outbound proxy still
/// routes the request; `fetch` performs the same public resolution pre-flight
/// for that path.
fn discovery_public_client(
    security: &SecurityPolicy,
    timeout: Duration,
) -> Result<reqwest::Client, DiscoveryError> {
    let builder = reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if security.outbound_proxy.is_some() {
        return apply_outbound_policy(builder, security, false)
            .and_then(reqwest::ClientBuilder::build)
            .map_err(|_| DiscoveryError::ClientUnavailable);
    }
    builder
        .dns_resolver(Arc::new(EgressResolver::with_allowlist(
            false,
            Arc::from(Vec::new()),
        )))
        .build()
        .map_err(|_| DiscoveryError::ClientUnavailable)
}

/// Whether a hostname used by a public document resolves only to public
/// addresses.
///
/// IP literals and local/single-label hostnames are checked statically even
/// when an outbound proxy is configured. When no outbound proxy is set, local
/// DNS resolution pins the same public-only rule ahead of the connection;
/// when an outbound proxy is configured, direct external DNS may be absent in
/// the container so name resolution is delegated to the proxy.
async fn public_resolution_allowed(address: &Url, security: &SecurityPolicy) -> bool {
    let Some(host) = address.host_str() else {
        return false;
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return public_address(ip);
    }
    if !valid_domain(host) {
        return false;
    }
    if security.outbound_proxy.is_some() {
        return true;
    }
    let port = address.port_or_known_default().unwrap_or(443);
    let Ok(Ok(addresses)) = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((host, port)),
    )
    .await
    else {
        return false;
    };
    let mut any = false;
    for address in addresses {
        any = true;
        if !public_address(address.ip()) {
            return false;
        }
    }
    any
}

/// Fetches one address under the deployment's policy and a body cap.
///
/// A redirect is returned, not followed: each caller decides whether its rule
/// admits the next hop. The endpoint policy is checked before the request, and
/// `apply_outbound_policy`'s resolver answers the same question for DNS. A
/// fetch derived from a public document additionally requires every resolved
/// address to be public, even when the deployment allows private endpoints.
async fn fetch(
    client: &reqwest::Client,
    address: &Url,
    limit: u64,
    security: &SecurityPolicy,
    require_public: bool,
) -> Result<Fetched, FetchFailure> {
    if !endpoint_is_allowed(security, address.host_str().unwrap_or_default(), false) {
        return Err(FetchFailure::Policy);
    }
    if require_public && !public_resolution_allowed(address, security).await {
        return Err(FetchFailure::Policy);
    }
    let response = client.get(address.clone()).send().await.map_err(|error| {
        if find_policy_error(&error).is_some() {
            FetchFailure::Policy
        } else if error.is_timeout() {
            FetchFailure::Timeout
        } else {
            FetchFailure::Unreachable
        }
    })?;
    let status = response.status().as_u16();
    if response.status().is_redirection() {
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        return Ok(Fetched {
            status,
            location,
            body: Vec::new(),
        });
    }
    if !response.status().is_success() {
        return Err(FetchFailure::Status(status));
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        return Err(FetchFailure::TooLarge);
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            if error.is_timeout() {
                FetchFailure::Timeout
            } else {
                FetchFailure::Unreachable
            }
        })?;
        if body.len().saturating_add(chunk.len()) as u64 > limit {
            return Err(FetchFailure::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }

    Ok(Fetched {
        status,
        location: None,
        body,
    })
}

#[cfg(test)]
mod tests;
