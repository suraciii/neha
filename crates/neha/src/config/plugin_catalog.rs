//! Deployment plugin directory configuration and Deployment OAuth clients.
//!
//! These types are shared by Space configuration and the Control Plane's
//! Deployment-wide plugin settings. One validation serves both `config.toml`
//! loading and the Console/CLI management, so saved settings mean the same as
//! configured ones.

use url::Url;

use crate::config::ConfigError;
use crate::record::OAuthTokenAuthMethod;

/// The most index bases a Space may configure.
pub const MAX_INDEXES: usize = 8;

/// The most bytes one index base URL may carry.
const MAX_BASE_BYTES: usize = 2048;

/// Why one configured base URL is not one the Space fetches from.
const BASE_RULE: &str = "is an https URL with no query or fragment";

/// Parses and normalizes one configured index base URL.
///
/// The base names the directory the index lives under: `index.json` and every
/// archive path resolve below it. A base carries no query or fragment and keeps
/// no trailing slashes, so two spellings of one base name one cache entry. The
/// path may be empty, which makes the host the index's directory.
///
/// A base written as the index document itself — `https://host/team/index.json`
/// — normalizes to the directory that holds it (`https://host/team`). One base
/// rule therefore serves the Console, the Host's stored index, the CLI, and the
/// fetch: a base names its directory once, and no caller can request
/// `.../index.json/index.json`.
///
/// HTTPS is required everywhere. Plain HTTP is accepted only on a loopback
/// address, which is how a test or a Space on this machine is served an index;
/// a configured index is otherwise expected to be a remote HTTPS registry.
///
/// # Errors
///
/// Returns the reason, as the rest of a sentence, when the text is not a base:
/// it is too long or carries a control character, or it does not parse as an
/// https URL with a host and without a query or fragment.
pub fn parse_base(raw: &str) -> Result<String, String> {
    Ok(base_parts(raw)?.0)
}

/// Returns the comparison key that decides whether two bases name one index.
///
/// A base keeps the spelling its operator wrote, and that spelling is the
/// address the Space fetches. Two spellings can still address one document, so
/// the configuration compares keys: a percent-encoded unreserved byte is
/// decoded (`%7E` is `~`), and every remaining escape uses uppercase hex. A
/// reserved escape stays an escape, because `%2F` and `/` need not name one
/// path to the server. A trailing `/index.json` and trailing slashes are the
/// same directory spelling [`parse_base`] normalizes away, so they are dropped
/// from the key too.
pub fn base_key(base: &str) -> String {
    let characters: Vec<char> = base.chars().collect();
    let mut key = String::with_capacity(base.len());
    let mut index = 0;
    while index < characters.len() {
        if characters[index] == '%'
            && index + 2 < characters.len()
            && let (Some(high), Some(low)) = (
                hex_value(characters[index + 1]),
                hex_value(characters[index + 2]),
            )
        {
            let byte = high << 4 | low;
            let decoded = byte as char;
            if decoded.is_ascii_alphanumeric() || matches!(decoded, '-' | '.' | '_' | '~') {
                key.push(decoded);
            } else {
                key.push('%');
                for nibble in [high, low] {
                    key.push(
                        std::char::from_digit(u32::from(nibble), 16)
                            .unwrap()
                            .to_ascii_uppercase(),
                    );
                }
            }
            index += 3;
            continue;
        }
        // A malformed escape is not an escape. Its `%` becomes a byte no
        // base text can carry, because parse_base refuses control characters
        // and an encoded `%00` stays the three characters `%00`. A plain
        // `%` here could collide with a valid escape sequence that follows.
        if characters[index] == '%' {
            key.push('\u{0}');
        } else {
            key.push(characters[index]);
        }
        index += 1;
    }
    loop {
        let trimmed = key.trim_end_matches('/');
        let stripped = trimmed.strip_suffix("/index.json").unwrap_or(trimmed);
        if stripped.len() == key.len() {
            break;
        }
        key.truncate(stripped.len());
    }

    key
}

/// Returns one hexadecimal digit's value.
fn hex_value(character: char) -> Option<u8> {
    character.to_digit(16).map(|value| value as u8)
}

/// Returns one base's normalized text, parsed address, and trimmed path.
fn base_parts(raw: &str) -> Result<(String, Url, String), String> {
    if raw.is_empty() || raw.len() > MAX_BASE_BYTES || raw.chars().any(char::is_control) {
        return Err(format!("is 1 to {MAX_BASE_BYTES} printable bytes"));
    }
    let mut address = Url::parse(raw).map_err(|_| BASE_RULE.to_owned())?;
    let transport = match address.scheme() {
        "https" => address.has_host(),
        "http" => url_is_loopback(&address),
        _ => false,
    };
    if !transport || address.query().is_some() || address.fragment().is_some() {
        return Err(BASE_RULE.to_owned());
    }
    if !address.username().is_empty() || address.password().is_some() {
        return Err("names no user name or password".to_owned());
    }
    let path = address.path().trim_end_matches('/').to_owned();
    // A base written as the index document itself names the directory that
    // holds the document: the index URL is always `<base>/index.json`, so a
    // trailing `/index.json` (or several) can never be part of the base.
    let mut path = path;
    loop {
        let stripped = path.strip_suffix("/index.json").unwrap_or(&path);
        let stripped = stripped.trim_end_matches('/');
        if stripped.len() == path.len() {
            break;
        }
        path = stripped.to_owned();
    }
    address.set_path(&path);
    address.set_query(None);
    address.set_fragment(None);
    let mut text = address.to_string();
    if path.is_empty() {
        // A special URL always serializes a path, and the root path is the one
        // separator. The normalized root base names no path.
        text.truncate(text.trim_end_matches('/').len());
    }
    // Percent encoding may make the normalized form longer than the text the
    // operator wrote, and this text is what a record and a page hold.
    if text.len() > MAX_BASE_BYTES {
        return Err(format!("is 1 to {MAX_BASE_BYTES} printable bytes"));
    }
    // The parsed address is read back from the normalized text, so the address
    // a caller builds on and the text a caller sees name the same base.
    let address = Url::parse(&text).map_err(|_| BASE_RULE.to_owned())?;

    Ok((text, address, path))
}

/// Returns whether an HTTP(S) URL names this machine: `localhost` or a
/// loopback IP literal.
///
/// This is the one loopback spelling rule shared by the Space's MCP clients,
/// package indexes, OAuth metadata fetches, and plugin archive sources, so two
/// transports cannot disagree about which plain-HTTP addresses need no
/// certificate.
#[must_use]
pub fn url_is_loopback(url: &Url) -> bool {
    match url.host_str() {
        Some(host) if host.eq_ignore_ascii_case("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback()),
        None => false,
    }
}

/// The `[mcp]` section of a Space's configuration.
///
/// A preconfigured OAuth client is deployment data, not record data: it names
/// no credential that belongs to one User, so every Space member reaches the
/// server through the client the Operator registered. A Space Admin may still
/// configure the Space's own client for one server; that one wins.
///
/// `allowed_domains` optionally restricts which hostnames new remote MCP server
/// URLs may target (exact host such as `mcp.stripe.com` or wildcard subdomain
/// such as `*.corp.example.com`). An empty list keeps the default unrestricted
/// behavior.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpConfig {
    /// The OAuth clients the Operator preconfigured, matched by server URL.
    pub oauth_clients: Vec<OAuthClientConfig>,
    /// Optional domain allowlist for new remote MCP server URLs.
    pub allowed_domains: Vec<String>,
}

/// The most domain rules `[mcp] allowed_domains` may list.
pub const MAX_ALLOWED_MCP_DOMAINS: usize = 64;

impl McpConfig {
    /// Returns whether a remote MCP server URL is permitted by
    /// [`Self::allowed_domains`].
    #[must_use]
    pub fn allows_url(&self, url: &str) -> bool {
        mcp_url_matches_allowed_domains(url, &self.allowed_domains)
    }
}

/// Returns whether a remote MCP server URL is permitted by `allowed_domains`.
///
/// An empty allowlist admits every URL that already passes transport and
/// egress checks. When non-empty, the URL's canonical host must match at least
/// one exact host, IP literal, or `*.suffix` wildcard rule (case-insensitively).
#[must_use]
pub fn mcp_url_matches_allowed_domains(url: &str, allowed_domains: &[String]) -> bool {
    if allowed_domains.is_empty() {
        return true;
    }
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    let host = match parsed.host() {
        Some(url::Host::Domain(domain)) => domain
            .strip_suffix('.')
            .unwrap_or(domain)
            .to_ascii_lowercase(),
        Some(url::Host::Ipv4(addr)) => addr.to_string(),
        Some(url::Host::Ipv6(addr)) => addr.to_string(),
        None => return false,
    };
    if host.is_empty() {
        return false;
    }
    allowed_domains.iter().any(|rule| {
        if let Some(suffix) = rule.strip_prefix("*.") {
            host.len() > suffix.len() + 1
                && host.ends_with(suffix)
                && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
        } else {
            host == *rule
        }
    })
}

/// Parses and normalizes one `[mcp] allowed_domains` entry.
///
/// Accepts an exact lowercase hostname (for example `mcp.stripe.com` or
/// `localhost`), an IP literal (for example `127.0.0.1`), or a wildcard
/// subdomain (`*.corp.example.com`). Rejects bare wildcards (`*`), schemes,
/// paths, ports, and control characters.
pub fn parse_allowed_mcp_domain(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.chars().any(char::is_control) {
        return Err("is a 1 to 253 byte hostname or *.domain rule".to_owned());
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return Ok(ip.to_string());
    }
    let normalized = trimmed
        .strip_suffix('.')
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if let Some(suffix) = normalized.strip_prefix("*.") {
        if !valid_mcp_domain_host(suffix) || !suffix.contains('.') {
            return Err(format!(
                "invalid wildcard MCP domain `{trimmed}` (use `*.example.com`)"
            ));
        }
        return Ok(format!("*.{suffix}"));
    }
    if !valid_mcp_domain_host(&normalized) {
        return Err(format!("invalid MCP domain `{trimmed}`"));
    }
    Ok(normalized)
}

/// Validates, normalizes, and deduplicates a list of `[mcp] allowed_domains`.
pub fn validate_allowed_mcp_domains(
    entries: impl IntoIterator<Item = String>,
) -> Result<Vec<String>, ConfigError> {
    let mut allowed = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in entries {
        if allowed.len() >= MAX_ALLOWED_MCP_DOMAINS {
            return Err(ConfigError::Invalid(format!(
                "mcp.allowed_domains names at most {MAX_ALLOWED_MCP_DOMAINS} domains"
            )));
        }
        let normalized = parse_allowed_mcp_domain(&raw).map_err(|reason| {
            ConfigError::Invalid(format!("a mcp.allowed_domains entry {reason}"))
        })?;
        if seen.insert(normalized.clone()) {
            allowed.push(normalized);
        }
    }
    Ok(allowed)
}

/// Whether `host` is a valid lowercase DNS hostname without wildcards or ports.
fn valid_mcp_domain_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    })
}

/// One OAuth client an Operator preconfigured for a remote MCP server.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthClientConfig {
    /// The exact MCP server URL the client belongs to.
    pub url: String,
    /// The public client identifier the authorization server issued.
    pub client_id: String,
    /// The confidential client's secret, read from `client_secret_env`.
    pub client_secret: Option<String>,
    /// How the client presents its secret at the token endpoint.
    pub auth_method: OAuthTokenAuthMethod,
    /// The scope the client asks for; absent asks for what discovery names.
    pub scopes: Option<String>,
    /// Whether the authorization request carries the RFC 8707 `resource`.
    ///
    /// A standard MCP authorization server requires it. The switch exists only
    /// for a provider known to reject the parameter, and defaults to true so
    /// security never depends on an operator remembering it.
    pub send_resource: bool,
}

impl std::fmt::Debug for OAuthClientConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A configuration printed for a log must not print its secret: the
        // deployment's environment variable is the only place the value lives
        // outside the token request.
        formatter
            .debug_struct("OAuthClientConfig")
            .field("url", &self.url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("auth_method", &self.auth_method)
            .field("scopes", &self.scopes)
            .field("send_resource", &self.send_resource)
            .finish()
    }
}

impl OAuthClientConfig {
    /// Whether this client is the one for an MCP server address.
    ///
    /// Matching compares canonical URLs: the host is lowercased, a default
    /// port is dropped, and trailing slashes are removed, so two spellings of
    /// one server address name the same client.
    #[must_use]
    pub fn matches(&self, url: &str) -> bool {
        match (
            normalize_oauth_client_url(&self.url),
            normalize_oauth_client_url(url),
        ) {
            (Some(left), Some(right)) => left == right,
            _ => self.url == url,
        }
    }

    /// Returns the client with its URL canonicalized and its values checked.
    ///
    /// This is the one validation both `config.toml` loading and the Control
    /// Plane's OAuth client management use, so a client an Operator saves is
    /// one a Space can use.
    pub fn validated(mut self) -> Result<Self, ConfigError> {
        let url = normalize_oauth_client_url(&self.url)
            .filter(|url| crate::record::McpServerAdded::valid_url(url));
        let Some(url) = url else {
            return Err(ConfigError::Invalid(
                "an OAuth client url is an https address, or http on a loopback address".to_owned(),
            ));
        };
        self.url = url;
        let client_id = self.client_id.trim().to_owned();
        if client_id.is_empty() || client_id.len() > 512 || client_id.chars().any(char::is_control)
        {
            return Err(ConfigError::Invalid(
                "an OAuth client id is 1 to 512 printable bytes".to_owned(),
            ));
        }
        self.client_id = client_id;
        if let Some(scopes) = self.scopes.as_mut() {
            *scopes = scopes.trim().to_owned();
            if scopes.is_empty() || scopes.len() > 2048 || scopes.chars().any(char::is_control) {
                return Err(ConfigError::Invalid(
                    "OAuth client scopes are 1 to 2048 printable bytes".to_owned(),
                ));
            }
        }
        if let Some(secret) = self.client_secret.as_ref()
            && (secret.is_empty() || secret.chars().any(char::is_control))
        {
            return Err(ConfigError::Invalid(
                "an OAuth client secret is non-empty and carries no control character".to_owned(),
            ));
        }
        if self.auth_method.presents_secret() && self.client_secret.is_none() {
            return Err(ConfigError::Invalid(
                "a confidential OAuth client requires a client secret".to_owned(),
            ));
        }
        if matches!(self.auth_method, OAuthTokenAuthMethod::None) && self.client_secret.is_some() {
            return Err(ConfigError::Invalid(
                "a public OAuth client cannot carry a client secret".to_owned(),
            ));
        }
        Ok(self)
    }
}

/// The most OAuth clients a Deployment may preconfigure.
pub const MAX_OAUTH_CLIENTS: usize = 32;

/// Returns the canonical spelling of an MCP server URL used to match an
/// OAuth client: lowercase host, no default port, and no trailing slash.
#[must_use]
pub fn normalize_oauth_client_url(text: &str) -> Option<String> {
    let mut url = Url::parse(text.trim()).ok()?;
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(if path.is_empty() { "/" } else { &path });
    let mut normalized = url.to_string();
    if url.path() == "/" && url.query().is_none() && normalized.ends_with('/') {
        normalized.pop();
    }
    Some(normalized)
}

/// The public MCP directory an Operator may let a Space search on demand.
///
/// A directory is off unless the Operator names it here; a Space never
/// contacts a public directory on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublicDirectoryKind {
    /// The `integrations.sh` directory.
    IntegrationsSh,
    /// The official MCP Registry.
    McpRegistry,
}

impl PublicDirectoryKind {
    /// Returns the stored spelling of the directory kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IntegrationsSh => "integrations_sh",
            Self::McpRegistry => "mcp_registry",
        }
    }

    /// Parses the stored spelling of the directory kind.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "integrations_sh" => Some(Self::IntegrationsSh),
            "mcp_registry" => Some(Self::McpRegistry),
            _ => None,
        }
    }

    /// Returns the default base URL of the directory.
    #[must_use]
    pub const fn default_url(self) -> &'static str {
        match self {
            Self::IntegrationsSh => "https://integrations.sh",
            Self::McpRegistry => "https://registry.modelcontextprotocol.io",
        }
    }
}

/// The package settings a Deployment applies to its Spaces.
///
/// An empty source list allows no repositories or directories. The built-in
/// official directory is available unless `builtin_index` disables it; the
/// Operator names the additional package indexes to browse and install from.
/// `hidden_builtins` keeps a built-in package out of the directory and out of
/// installation by name without disabling the whole built-in index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginsConfig {
    /// Source prefixes a package may come from.
    pub sources: Vec<String>,
    /// Index base URLs, without their trailing slashes.
    pub indexes: Vec<String>,
    /// Whether the built-in official directory is available.
    pub builtin_index: bool,
    /// Built-in package names the Operator hides from the official directory.
    pub hidden_builtins: Vec<String>,
    /// The subset of `indexes` the Operator marks as trusted official
    /// directories.
    pub trusted_indexes: Vec<String>,
    /// The public MCP directory a Space may search on demand, when enabled.
    pub public_directory_kind: Option<PublicDirectoryKind>,
    /// The base URL of the public directory, when the Operator overrides it.
    pub public_directory_url: Option<String>,
    /// Whether a Space Admin or single-member Space may add a custom MCP URL.
    pub allow_custom_mcp_urls: bool,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            indexes: Vec::new(),
            builtin_index: true,
            hidden_builtins: Vec::new(),
            trusted_indexes: Vec::new(),
            public_directory_kind: None,
            public_directory_url: None,
            allow_custom_mcp_urls: true,
        }
    }
}

/// Checks and canonicalizes one Deployment plugin configuration.
///
/// This is the one validation both `config.toml` loading and the Control
/// Plane's settings management use.
///
/// # Errors
///
/// Returns [`ConfigError::Invalid`] naming the first value that breaks a
/// limit or rule.
pub fn validate_plugins_config(config: PluginsConfig) -> Result<PluginsConfig, ConfigError> {
    if config.sources.len() > 64 {
        return Err(ConfigError::Invalid(
            "plugins.sources names at most 64 sources".to_owned(),
        ));
    }
    for source in &config.sources {
        if source.is_empty() || source.len() > 512 || source.chars().any(char::is_control) {
            return Err(ConfigError::Invalid(
                "a plugins.sources entry is 1 to 512 printable bytes".to_owned(),
            ));
        }
    }

    if config.indexes.len() > MAX_INDEXES {
        return Err(ConfigError::Invalid(format!(
            "plugins.indexes names at most {} indexes",
            MAX_INDEXES
        )));
    }
    // One parser decides what a base is, for the configuration and for
    // every fetch: a base the configuration stores is one the Space can
    // read, and the stored form is the one cache entries are keyed by.
    // Two spellings of one address are one index: the key decodes the
    // escapes that name the same byte, while the stored base keeps the
    // spelling its operator wrote for the fetch. Naming one index twice
    // would show it and its packages twice on Browse.
    let mut indexes = Vec::with_capacity(config.indexes.len());
    let mut seen = std::collections::HashSet::with_capacity(config.indexes.len());
    for index in config.indexes {
        let base = parse_base(&index)
            .map_err(|reason| ConfigError::Invalid(format!("a plugins.indexes entry {reason}")))?;
        if !seen.insert(base_key(&base)) {
            return Err(ConfigError::Invalid(format!(
                "plugins.indexes names `{base}` more than once"
            )));
        }
        indexes.push(base);
    }
    let configured_by_key: std::collections::HashMap<String, String> = indexes
        .iter()
        .map(|base| (base_key(base), base.clone()))
        .collect();

    if config.trusted_indexes.len() > MAX_INDEXES {
        return Err(ConfigError::Invalid(format!(
            "plugins.trusted_indexes names at most {} indexes",
            MAX_INDEXES
        )));
    }
    let mut trusted = Vec::with_capacity(config.trusted_indexes.len());
    let mut seen_trusted = std::collections::HashSet::with_capacity(config.trusted_indexes.len());
    for index in config.trusted_indexes {
        let base = parse_base(&index).map_err(|reason| {
            ConfigError::Invalid(format!("a plugins.trusted_indexes entry {reason}"))
        })?;
        let key = base_key(&base);
        let Some(configured) = configured_by_key.get(&key) else {
            return Err(ConfigError::Invalid(format!(
                "plugins.trusted_indexes names `{base}`, which is not one of plugins.indexes"
            )));
        };
        if seen_trusted.insert(key) {
            trusted.push(configured.clone());
        }
    }

    if config.hidden_builtins.len() > 64 {
        return Err(ConfigError::Invalid(
            "plugins.hidden_builtins names at most 64 built-in packages".to_owned(),
        ));
    }
    let mut hidden_seen = std::collections::HashSet::with_capacity(config.hidden_builtins.len());
    for name in &config.hidden_builtins {
        if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
            return Err(ConfigError::Invalid(
                "a plugins.hidden_builtins entry is 1 to 64 printable bytes".to_owned(),
            ));
        }
        if !hidden_seen.insert(name.as_str()) {
            return Err(ConfigError::Invalid(format!(
                "plugins.hidden_builtins names `{name}` more than once"
            )));
        }
    }

    let public_directory_url = match (&config.public_directory_kind, &config.public_directory_url) {
        (None, Some(_)) => {
            return Err(ConfigError::Invalid(
                "plugins.public_directory_url requires plugins.public_directory_kind".to_owned(),
            ));
        }
        (Some(_), Some(url)) => Some(parse_base(url).map_err(|reason| {
            ConfigError::Invalid(format!("a plugins.public_directory_url entry {reason}"))
        })?),
        (Some(_), None) => None,
        (None, None) => None,
    };

    Ok(PluginsConfig {
        sources: config.sources,
        indexes,
        builtin_index: config.builtin_index,
        hidden_builtins: config.hidden_builtins,
        trusted_indexes: trusted,
        public_directory_kind: config.public_directory_kind,
        public_directory_url,
        allow_custom_mcp_urls: config.allow_custom_mcp_urls,
    })
}

/// The deployment-wide plugin settings and OAuth clients a fresh start reads.
///
/// A Deployment applies these until an Operator explicitly overrides them in
/// the Console. The `[plugins]` and `[[mcp.oauth_clients]]` sections of
/// `<root>/host/config.toml` win over the legacy root `<root>/config.toml`;
/// an absent section keeps the default. The client secrets named by
/// `client_secret_env` are resolved from the process environment once here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeploymentPluginSeed {
    /// The plugin settings the Deployment starts with.
    pub plugins: PluginsConfig,
    /// The Deployment OAuth clients the Deployment starts with.
    pub oauth_clients: Vec<OAuthClientConfig>,
    /// Optional domain allowlist for new remote MCP server URLs.
    pub allowed_mcp_domains: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::{PluginsConfig, base_key, parse_base, validate_plugins_config};

    #[test]
    fn a_base_written_as_its_index_document_normalizes_to_the_directory() {
        for (raw, normalized) in [
            (
                "https://plugins.example.com/neha",
                "https://plugins.example.com/neha",
            ),
            (
                "https://plugins.example.com/neha/",
                "https://plugins.example.com/neha",
            ),
            (
                "https://plugins.example.com/neha/index.json",
                "https://plugins.example.com/neha",
            ),
            (
                "https://plugins.example.com/neha/index.json/",
                "https://plugins.example.com/neha",
            ),
            (
                "https://plugins.example.com/index.json",
                "https://plugins.example.com",
            ),
            (
                "http://127.0.0.1:8099/team/index.json",
                "http://127.0.0.1:8099/team",
            ),
            (
                "https://plugins.example.com/team/index.json/index.json",
                "https://plugins.example.com/team",
            ),
        ] {
            assert_eq!(parse_base(raw).unwrap(), normalized, "{raw}");
        }
    }

    #[test]
    fn two_spellings_of_one_index_have_one_base_key() {
        for (one, other) in [
            (
                "https://plugins.example.com/neha/index.json",
                "https://plugins.example.com/neha",
            ),
            (
                "https://plugins.example.com/neha/index.json/",
                "https://plugins.example.com/neha/",
            ),
            (
                "https://plugins.example.com/index.json",
                "https://plugins.example.com/",
            ),
        ] {
            assert_eq!(base_key(one), base_key(other), "{one} vs {other}");
        }
    }

    #[test]
    fn configured_indexes_keep_one_directory_and_match_their_trusted_spelling() {
        let config = validate_plugins_config(PluginsConfig {
            indexes: vec!["https://plugins.example.com/neha/index.json".to_owned()],
            trusted_indexes: vec!["https://plugins.example.com/neha".to_owned()],
            ..PluginsConfig::default()
        })
        .unwrap();
        assert_eq!(config.indexes, ["https://plugins.example.com/neha"]);
        assert_eq!(config.trusted_indexes, ["https://plugins.example.com/neha"]);

        let duplicate = validate_plugins_config(PluginsConfig {
            indexes: vec![
                "https://plugins.example.com/neha".to_owned(),
                "https://plugins.example.com/neha/index.json".to_owned(),
            ],
            ..PluginsConfig::default()
        })
        .unwrap_err();
        assert!(
            duplicate.to_string().contains("more than once"),
            "{duplicate}"
        );
    }

    #[test]
    fn allowed_mcp_domains_matches_exact_wildcard_and_rejects_broad_rules() {
        use super::{McpConfig, parse_allowed_mcp_domain, validate_allowed_mcp_domains};

        assert_eq!(
            parse_allowed_mcp_domain("MCP.Stripe.COM.").unwrap(),
            "mcp.stripe.com"
        );
        assert_eq!(
            parse_allowed_mcp_domain("*.Corp.Example.com").unwrap(),
            "*.corp.example.com"
        );
        assert_eq!(parse_allowed_mcp_domain("127.0.0.1").unwrap(), "127.0.0.1");
        assert!(parse_allowed_mcp_domain("*").is_err());
        assert!(parse_allowed_mcp_domain("*.com").is_err());
        assert!(parse_allowed_mcp_domain("https://mcp.stripe.com").is_err());
        assert!(parse_allowed_mcp_domain("mcp.stripe.com/mcp").is_err());
        assert!(parse_allowed_mcp_domain("mcp.stripe.com:443").is_err());

        let unrestricted = McpConfig::default();
        assert!(unrestricted.allows_url("https://anywhere.example.com/mcp"));

        let restricted = McpConfig {
            oauth_clients: Vec::new(),
            allowed_domains: validate_allowed_mcp_domains([
                "mcp.stripe.com".to_owned(),
                "*.corp.example.com".to_owned(),
            ])
            .unwrap(),
        };
        assert!(restricted.allows_url("https://mcp.stripe.com/v1/mcp"));
        assert!(restricted.allows_url("https://MCP.STRIPE.COM/mcp"));
        assert!(restricted.allows_url("https://docs.corp.example.com/mcp"));
        assert!(restricted.allows_url("https://a.b.corp.example.com/mcp"));
        assert!(!restricted.allows_url("https://corp.example.com/mcp"));
        assert!(!restricted.allows_url("https://evilcorp.example.com/mcp"));
        assert!(!restricted.allows_url("https://other.example.com/mcp"));

        let ipv6_mapped = McpConfig {
            oauth_clients: Vec::new(),
            allowed_domains: validate_allowed_mcp_domains(["::ffff:127.0.0.1".to_owned()]).unwrap(),
        };
        assert!(ipv6_mapped.allows_url("http://[::ffff:127.0.0.1]:8080/mcp"));
    }
}
