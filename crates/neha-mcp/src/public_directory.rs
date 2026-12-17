//! Searching the Operator-enabled public MCP directories on demand.
//!
//! A public directory is never contacted on its own: the Operator names the
//! kind and base in the Deployment settings, and a Space searches only when an
//! Admin asks for one search. Two adapters read the two upstream shapes into
//! one [`DirectoryEntry`] list:
//!
//! - [`PublicDirectoryKind::IntegrationsSh`] reads
//!   `GET <base>/api/search?q=<query>&limit=8` and keeps only `kind == "mcp"`
//!   surfaces whose HTTPS address is on the result's own `domain` (or a
//!   subdomain of it): the directory's domain verification is what makes the
//!   entry first-party.
//! - [`PublicDirectoryKind::McpRegistry`] reads
//!   `GET <base>/v0.1/servers?search=<query>&limit=10` and keeps only entries
//!   the registry marks `status == "active"` and `isLatest == true` that publish
//!   an HTTPS `streamable-http` remote. An entry under `io.github.*` is a
//!   community repository publication; every other namespace is official.
//!
//! Every search obeys the deployment's [`SecurityPolicy`]: the base is
//! normalized by the one base rule, the response is capped at
//! [`MAX_SEARCH_RESPONSE_BYTES`], the request has a four second budget, and no
//! redirect is followed. A query shorter than [`MIN_QUERY_CHARS`] Unicode
//! characters is refused before any request is made, matching the upstream
//! registry's own minimum.
//!
//! The results are discovery hints, not installs: an entry's MCP URL and
//! configured headers are validated here, and the Space previews the server
//! with [`crate::discovery::read_remote_mcp_details`] before an Admin installs
//! it. A configured header that could carry a credential, one the client owns,
//! or one that is not a valid HTTP header field skips the entry: credentials
//! come only from the Vault.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::Url;
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::Value;

use crate::SecurityPolicy;
use crate::discovery::{clean_display, safe_link_url};
use crate::host_suffix::{is_public_suffix, valid_dns_label, valid_domain};
use crate::mcp::header_class;
use crate::net::{apply_outbound_policy, endpoint_is_allowed, find_policy_error};

pub use neha::config::PublicDirectoryKind;

/// How long one directory search request may take.
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(4);
/// The most bytes one directory response may carry.
pub const MAX_SEARCH_RESPONSE_BYTES: u64 = 256 * 1024;
/// The most entries one search returns.
pub const MAX_SEARCH_RESULTS: usize = 10;
/// The fewest Unicode characters a query may have.
pub const MIN_QUERY_CHARS: usize = 3;

/// The `limit` the integrations.sh search asks for.
const INTEGRATIONS_SH_LIMIT: &str = "8";
/// The `limit` the MCP Registry search asks for.
const MCP_REGISTRY_LIMIT: &str = "10";
/// The most characters of a query one search sends.
const MAX_QUERY_CHARS: usize = 200;
/// The most characters an entry's name may carry.
const MAX_ENTRY_NAME_CHARS: usize = 200;
/// The most characters an entry's description may carry.
const MAX_DESCRIPTION_CHARS: usize = 500;
/// The most characters an entry's version may carry.
const MAX_VERSION_CHARS: usize = 64;
/// The most bytes an entry's address may carry.
const MAX_URL_BYTES: usize = 2048;
/// The most bytes one configured header value may carry.
const MAX_HEADER_VALUE_BYTES: usize = 4096;
/// The MCP Registry's official metadata key.
const OFFICIAL_META_KEY: &str = "io.modelcontextprotocol.registry/official";

/// One public directory entry a Space may preview and install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    /// The name the directory publishes, clipped.
    pub name: String,
    /// The version the directory publishes, when it publishes one.
    pub version: Option<String>,
    /// The description the directory publishes, clipped.
    pub description: Option<String>,
    /// The directory's page or the service's homepage, when it is a valid
    /// HTTPS (or loopback HTTP) link.
    pub homepage: Option<String>,
    /// The MCP endpoint: HTTPS with no credentials, query, or fragment.
    pub mcp_url: String,
    /// Fixed headers the directory configures: never credentials or headers the
    /// client owns.
    pub headers: BTreeMap<String, String>,
    /// Whether the directory says the server needs a sign-in.
    pub auth_required: bool,
    /// Whether the MCP URL's host is the entry's own verified domain.
    pub first_party: bool,
    /// Whether the entry is published under a verified official namespace.
    pub official: bool,
    /// The icon address the directory publishes, when it is a valid link; the
    /// client may display it, or use the icon the preview finds.
    pub icon_url: Option<String>,
}

/// Why one public directory search failed.
///
/// Every message is locally defined and carries no address or query the user
/// did not already provide to the Space; the upstream's own text never
/// enters one.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DirectorySearchError {
    /// The query is shorter than [`MIN_QUERY_CHARS`] Unicode characters.
    #[error("a public directory search needs a query of at least 3 characters")]
    QueryTooShort,
    /// The base is not a base URL (see [`neha::config::parse_base`]).
    #[error("the public directory base URL {0}")]
    InvalidBase(String),
    /// The deployment's outbound policy refuses the base address.
    #[error("the public directory address is not allowed by the deployment's outbound policy")]
    PolicyRefused,
    /// The directory could not be reached.
    #[error("the public directory could not be reached")]
    Unreachable,
    /// The directory did not answer inside the timeout.
    #[error("the public directory did not answer in time")]
    Timeout,
    /// The directory answered a non-success status.
    #[error("the public directory answered HTTP {0}")]
    Status(u16),
    /// The directory's answer is larger than [`MAX_SEARCH_RESPONSE_BYTES`].
    #[error("the public directory's answer is too large")]
    TooLarge,
    /// The directory's answer is not the JSON this build reads.
    #[error("the public directory's answer is not the JSON this Space reads")]
    InvalidResponse,
    /// The HTTP client for the search could not be built.
    #[error("the public directory search client could not be built")]
    ClientUnavailable,
}

/// Searches one public MCP directory for `query`.
///
/// `kind` picks the adapter and the default base URL; a non-empty `base`
/// overrides that default (for example, an Operator's internal mirror). The
/// base is normalized with the same rule package indexes use. The query is
/// trimmed; fewer than three Unicode characters return
/// [`DirectorySearchError::QueryTooShort`] before the base is parsed or any
/// request is made.
///
/// # Errors
///
/// Returns the reason the search could not complete; a successful answer with
/// no usable entry returns an empty list. A directory answering valid JSON
/// without its expected top-level list is [`DirectorySearchError::InvalidResponse`].
pub async fn search(
    kind: PublicDirectoryKind,
    base: &str,
    query: &str,
    security: &SecurityPolicy,
) -> Result<Vec<DirectoryEntry>, DirectorySearchError> {
    let query = query.trim();
    if query.chars().count() < MIN_QUERY_CHARS {
        return Err(DirectorySearchError::QueryTooShort);
    }
    let query: String = query.chars().take(MAX_QUERY_CHARS).collect();

    let base = effective_base(kind, base);
    let base = neha::config::parse_base(base).map_err(DirectorySearchError::InvalidBase)?;
    let mut address = Url::parse(&base).map_err(|_| {
        DirectorySearchError::InvalidBase("is an https URL with no query or fragment".to_owned())
    })?;
    let base_path = address.path().trim_end_matches('/').to_owned();
    let (path, query_key, limit) = match kind {
        PublicDirectoryKind::IntegrationsSh => (
            format!("{base_path}/api/search"),
            "q",
            INTEGRATIONS_SH_LIMIT,
        ),
        PublicDirectoryKind::McpRegistry => (
            format!("{base_path}/v0.1/servers"),
            "search",
            MCP_REGISTRY_LIMIT,
        ),
    };
    address.set_path(&path);
    address.set_query(None);
    address.set_fragment(None);
    address
        .query_pairs_mut()
        .append_pair(query_key, &query)
        .append_pair("limit", limit);

    if !endpoint_is_allowed(security, address.host_str().unwrap_or_default(), false) {
        return Err(DirectorySearchError::PolicyRefused);
    }
    let client = search_client(security)?;
    let response = client.get(address).send().await.map_err(|error| {
        if find_policy_error(&error).is_some() {
            DirectorySearchError::PolicyRefused
        } else if error.is_timeout() {
            DirectorySearchError::Timeout
        } else {
            DirectorySearchError::Unreachable
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(DirectorySearchError::Status(status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_SEARCH_RESPONSE_BYTES)
    {
        return Err(DirectorySearchError::TooLarge);
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            if error.is_timeout() {
                DirectorySearchError::Timeout
            } else {
                DirectorySearchError::Unreachable
            }
        })?;
        if body.len().saturating_add(chunk.len()) as u64 > MAX_SEARCH_RESPONSE_BYTES {
            return Err(DirectorySearchError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    let document: Value =
        serde_json::from_slice(&body).map_err(|_| DirectorySearchError::InvalidResponse)?;
    let entries = match kind {
        PublicDirectoryKind::IntegrationsSh => parse_integrations_sh(&document)?,
        PublicDirectoryKind::McpRegistry => parse_mcp_registry(&document)?,
    };

    Ok(entries.into_iter().take(MAX_SEARCH_RESULTS).collect())
}

/// The base one search reads: the Operator's override when it names one,
/// otherwise the kind's default URL.
fn effective_base(kind: PublicDirectoryKind, base: &str) -> &str {
    let base = base.trim();
    if base.is_empty() {
        kind.default_url()
    } else {
        base
    }
}

/// Whether an MCP address is served by the catalog entry's own domain.
///
/// The URL must be HTTPS on the default port with no credentials, query, or
/// fragment, and its host must be `domain` or a subdomain of it. A sibling
/// domain (`githubcopilot.com` for `github.com`), a look-alike suffix
/// (`evilgithub.com`), a different scheme, a non-default port, or user
/// information is not first-party. `domain` must itself be a DNS name of at
/// least two labels.
#[must_use]
pub fn is_first_party_catalog_host(url: &str, domain: &str) -> bool {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    // A shared or public suffix names no single publisher: a catalog entry
    // whose `domain` is `co.uk`, `workers.dev`, `run.app`, `up.railway.app`,
    // or `github.io` must not make every tenant under it first-party.
    if !valid_domain(&domain) || is_public_suffix(&domain) {
        return false;
    }
    let Ok(address) = Url::parse(url.trim()) else {
        return false;
    };
    if address.scheme() != "https" || !address.has_host() {
        return false;
    }
    if !address.username().is_empty() || address.password().is_some() {
        return false;
    }
    if address.query().is_some() || address.fragment().is_some() {
        return false;
    }
    if address.port_or_known_default() != Some(443) {
        return false;
    }
    address
        .host_str()
        .is_some_and(|host| host_matches_domain(host, &domain))
}

/// Whether the directory offers exactly this MCP URL with these fixed headers.
///
/// The address is compared after the normalization an OAuth client URL takes
/// (host lowercased, a default port dropped, a trailing slash ignored), and the
/// entry's visible headers must equal `headers` exactly. A caller cannot claim
/// an entry's provenance for another address or other configured headers. A
/// URL that does not parse matches nothing.
#[must_use]
pub fn offers(entries: &[DirectoryEntry], url: &str, headers: &BTreeMap<String, String>) -> bool {
    let Some(wanted) = neha::config::normalize_oauth_client_url(url) else {
        return false;
    };
    entries.iter().any(|entry| {
        entry.headers == *headers
            && neha::config::normalize_oauth_client_url(&entry.mcp_url).as_deref()
                == Some(wanted.as_str())
    })
}

/// Reads the integrations.sh search answer.
fn parse_integrations_sh(document: &Value) -> Result<Vec<DirectoryEntry>, DirectorySearchError> {
    let results = document
        .get("results")
        .and_then(Value::as_array)
        .ok_or(DirectorySearchError::InvalidResponse)?;
    let mut entries = Vec::new();
    for result in results {
        let Some(result) = result.as_object() else {
            continue;
        };
        let Some(domain) = result
            .get("domain")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|domain| domain.trim_end_matches('.'))
            .filter(|domain| !domain.is_empty())
        else {
            continue;
        };
        let domain = domain.to_ascii_lowercase();
        if !valid_domain(&domain) {
            continue;
        }
        let name = result
            .get("name")
            .and_then(Value::as_str)
            .and_then(|name| clean_display(name, MAX_ENTRY_NAME_CHARS))
            .unwrap_or_else(|| domain.clone());
        let description = result
            .get("description")
            .and_then(Value::as_str)
            .and_then(|text| clean_display(text, MAX_DESCRIPTION_CHARS));
        let version = result
            .get("version")
            .and_then(Value::as_str)
            .and_then(|text| clean_display(text, MAX_VERSION_CHARS));
        let homepage = result
            .get("homepage")
            .or_else(|| result.get("website"))
            .and_then(Value::as_str)
            .and_then(safe_link_url)
            .or_else(|| {
                result
                    .get("url")
                    .and_then(Value::as_str)
                    .and_then(safe_link_url)
            });
        let result_icon = result
            .get("icon")
            .and_then(Value::as_str)
            .and_then(safe_link_url);
        let Some(surfaces) = result.get("surfaces").and_then(Value::as_array) else {
            continue;
        };
        for surface in surfaces {
            let Some(surface) = surface.as_object() else {
                continue;
            };
            if surface.get("kind").and_then(Value::as_str) != Some("mcp") {
                continue;
            }
            let Some(url) = surface.get("url").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !is_first_party_catalog_host(url, &domain) || !valid_mcp_url(url) {
                continue;
            }
            let Some(headers) = safe_headers(surface.get("headers")) else {
                continue;
            };
            let icon_url = surface
                .get("icon")
                .and_then(Value::as_str)
                .and_then(safe_link_url)
                .or_else(|| result_icon.clone());
            entries.push(DirectoryEntry {
                name: name.clone(),
                version: version.clone(),
                description: description.clone(),
                homepage: homepage.clone(),
                mcp_url: url.to_owned(),
                headers,
                auth_required: auth_required_from(surface.get("auth")),
                first_party: true,
                official: true,
                icon_url,
            });
        }
    }

    Ok(entries)
}

/// Reads the MCP Registry search answer.
fn parse_mcp_registry(document: &Value) -> Result<Vec<DirectoryEntry>, DirectorySearchError> {
    let servers = document
        .get("servers")
        .and_then(Value::as_array)
        .ok_or(DirectorySearchError::InvalidResponse)?;
    let mut entries = Vec::new();
    for item in servers {
        let Some(item) = item.as_object() else {
            continue;
        };
        let server = item
            .get("server")
            .and_then(Value::as_object)
            .unwrap_or(item);
        let Some(metadata) = official_metadata(item, server) else {
            continue;
        };
        if metadata.get("status").and_then(Value::as_str) != Some("active") {
            continue;
        }
        if metadata.get("isLatest").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(name) = server
            .get("name")
            .and_then(Value::as_str)
            .and_then(|name| clean_display(name, MAX_ENTRY_NAME_CHARS))
        else {
            continue;
        };
        let description = server
            .get("description")
            .and_then(Value::as_str)
            .and_then(|text| clean_display(text, MAX_DESCRIPTION_CHARS));
        let version = server
            .get("version")
            .and_then(Value::as_str)
            .and_then(|text| clean_display(text, MAX_VERSION_CHARS));
        let homepage = server
            .get("websiteUrl")
            .or_else(|| server.get("homepage"))
            .or_else(|| server.get("website_url"))
            .and_then(Value::as_str)
            .and_then(safe_link_url);
        let icon_url = registry_icon(server);
        let Some(remotes) = server.get("remotes").and_then(Value::as_array) else {
            continue;
        };
        // One entry may offer several streamable-http remotes. The first one
        // whose URL and configured headers are safe to install is used; a
        // remote that carries a secret header (or an unconfigurable required
        // header) does not discard a later usable one.
        let Some((remote, mcp_url, headers)) = remotes
            .iter()
            .filter_map(Value::as_object)
            .find_map(|remote| {
                if remote.get("type").and_then(Value::as_str) != Some("streamable-http") {
                    return None;
                }
                let url = remote.get("url").and_then(Value::as_str).map(str::trim)?;
                if !valid_mcp_url(url) {
                    return None;
                }
                let headers = safe_headers(remote.get("headers"))?;
                Some((remote, url.to_owned(), headers))
            })
        else {
            continue;
        };
        let official = !is_community_namespace(&name);
        let first_party = official
            && publisher_domain(&name)
                .is_some_and(|domain| is_first_party_catalog_host(&mcp_url, &domain));
        entries.push(DirectoryEntry {
            name,
            version,
            description,
            homepage,
            mcp_url,
            headers,
            auth_required: remote_auth_required(remote),
            first_party,
            official,
            icon_url,
        });
    }

    Ok(entries)
}

/// The registry's official metadata object for one server item, when present.
fn official_metadata<'a>(
    item: &'a serde_json::Map<String, Value>,
    server: &'a serde_json::Map<String, Value>,
) -> Option<&'a serde_json::Map<String, Value>> {
    let from = |object: &'a serde_json::Map<String, Value>| {
        object
            .get("_meta")
            .and_then(|meta| meta.get(OFFICIAL_META_KEY))
            .and_then(Value::as_object)
    };
    from(item).or_else(|| from(server))
}

/// The first valid icon link a registry server publishes.
fn registry_icon(server: &serde_json::Map<String, Value>) -> Option<String> {
    let mut candidates: Vec<&Value> = Vec::new();
    if let Some(icons) = server.get("icons").and_then(Value::as_array) {
        candidates.extend(icons.iter());
    }
    if let Some(icon) = server.get("icon") {
        candidates.push(icon);
    }
    candidates.into_iter().find_map(|candidate| {
        let text = match candidate {
            Value::String(text) => Some(text.as_str()),
            Value::Object(object) => object
                .get("src")
                .or_else(|| object.get("url"))
                .or_else(|| object.get("href"))
                .and_then(Value::as_str),
            _ => None,
        };
        text.and_then(safe_link_url)
    })
}

/// Whether a registry remote says a sign-in is required.
///
/// Only an explicit auth declaration or a secret credential requirement counts:
/// a required fixed header such as `X-Api-Version` is public data a server
/// always asks for, not a sign-in. Secret headers are already refused when the
/// entry's headers are read, so a secret requirement in practice drops the
/// entry rather than reaching here.
fn remote_auth_required(remote: &serde_json::Map<String, Value>) -> bool {
    if auth_required_from(remote.get("auth")) {
        return true;
    }
    remote
        .get("headers")
        .and_then(Value::as_array)
        .is_some_and(|headers| {
            headers
                .iter()
                .any(|header| header.get("isSecret").and_then(Value::as_bool) == Some(true))
        })
}

/// Reads an upstream `auth` declaration: absent or `none` means anonymous.
fn auth_required_from(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(required)) => *required,
        Some(Value::String(kind)) => {
            let kind = kind.trim();
            !kind.is_empty() && !kind.eq_ignore_ascii_case("none")
        }
        Some(Value::Object(auth)) => auth.get("kind").and_then(Value::as_str).is_none_or(|kind| {
            let kind = kind.trim();
            !kind.is_empty() && !kind.eq_ignore_ascii_case("none")
        }),
        _ => false,
    }
}

/// Reads a directory's configured headers, refusing an unsafe entry.
///
/// `None` means the entry must be skipped: a header that could carry a
/// credential, a header the client owns, an invalid field name or value, a
/// duplicate spelling of one header, or a header marked secret. Missing or
/// `null` headers are an empty map.
fn safe_headers(value: Option<&Value>) -> Option<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    let mut seen = HashSet::new();
    let Some(value) = value else {
        return Some(headers);
    };
    match value {
        Value::Null => Some(headers),
        Value::Object(configured) => {
            for (name, value) in configured {
                let value = value.as_str()?;
                insert_header(&mut headers, &mut seen, name, value)?;
            }
            Some(headers)
        }
        Value::Array(configured) => {
            for entry in configured {
                let entry = entry.as_object()?;
                if entry.get("isSecret").and_then(Value::as_bool) == Some(true) {
                    return None;
                }
                let name = entry.get("name")?.as_str()?;
                // The registry's `KeyValueInput` marks a header as required
                // with `isRequired: true`. An optional header may carry no
                // value: there is nothing to configure, so it is skipped. A
                // required header with no value cannot be configured, so the
                // remote is unusable and a later remote may be tried instead.
                let required = entry.get("isRequired").and_then(Value::as_bool) == Some(true);
                let value = match entry.get("value") {
                    Some(Value::String(value)) => value.as_str(),
                    None | Some(Value::Null) => {
                        if required {
                            return None;
                        }
                        continue;
                    }
                    Some(_) => return None,
                };
                insert_header(&mut headers, &mut seen, name, value)?;
            }
            Some(headers)
        }
        _ => None,
    }
}

/// Adds one header after checking it is a safe, unique field.
fn insert_header(
    headers: &mut BTreeMap<String, String>,
    seen: &mut HashSet<String>,
    name: &str,
    value: &str,
) -> Option<()> {
    if name.is_empty() || header_class(name).is_some() {
        return None;
    }
    if HeaderName::from_bytes(name.as_bytes()).is_err() {
        return None;
    }
    if value.len() > MAX_HEADER_VALUE_BYTES || HeaderValue::from_str(value).is_err() {
        return None;
    }
    if !seen.insert(name.to_ascii_lowercase()) {
        return None;
    }
    headers.insert(name.to_owned(), value.to_owned());
    Some(())
}

/// Whether `url` is an HTTPS MCP endpoint with no credentials, query, or
/// fragment.
fn valid_mcp_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > MAX_URL_BYTES
        || url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    let Ok(address) = Url::parse(url) else {
        return false;
    };
    address.scheme() == "https"
        && address.has_host()
        && address.username().is_empty()
        && address.password().is_none()
        && address.query().is_none()
        && address.fragment().is_none()
}

/// Whether `host` is `domain` itself or a subdomain of it.
fn host_matches_domain(host: &str, domain: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == domain {
        return true;
    }
    host.strip_suffix(&format!(".{domain}")).is_some()
}

/// Whether a registry entry's namespace is a GitHub community publication.
///
/// `io.github` is the namespace every GitHub-hosted repository publishes
/// under; its entries are community publications, never the official
/// publisher. Both a bare `io.github/name` and a dotted `io.github.user/name`
/// are community; `io.githubfoo/name` is a different namespace, not a prefix
/// of `io.github`.
fn is_community_namespace(name: &str) -> bool {
    let namespace = name
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    namespace == "io.github" || namespace.starts_with("io.github.")
}

/// The domain a registry entry's reverse-DNS namespace names, if it has one.
///
/// `com.foreverworks/notion` names `foreverworks.com`; `io.github.*` is a
/// community repository publication and names no publisher domain. A
/// namespace that reverses to a shared or public suffix names no publisher
/// domain either.
fn publisher_domain(name: &str) -> Option<String> {
    if is_community_namespace(name) {
        return None;
    }
    let namespace = name.split('/').next()?;
    let labels: Vec<&str> = namespace.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| !valid_dns_label(label)) {
        return None;
    }
    let domain = labels.iter().rev().copied().collect::<Vec<_>>().join(".");
    (valid_domain(&domain) && !is_public_suffix(&domain)).then_some(domain)
}

/// Builds the HTTP client every directory search shares.
fn search_client(security: &SecurityPolicy) -> Result<reqwest::Client, DirectorySearchError> {
    let builder = reqwest::Client::builder()
        .connect_timeout(SEARCH_TIMEOUT)
        .timeout(SEARCH_TIMEOUT)
        // Ambient proxy environment variables never steer a tenant search; the
        // deployment's configured proxy is applied below.
        .no_proxy()
        // A redirect could leave the base the Operator configured; a search
        // never follows one.
        .redirect(reqwest::redirect::Policy::none());
    apply_outbound_policy(builder, security, false)
        .and_then(reqwest::ClientBuilder::build)
        .map_err(|_| DirectorySearchError::ClientUnavailable)
}

#[cfg(test)]
mod tests;
