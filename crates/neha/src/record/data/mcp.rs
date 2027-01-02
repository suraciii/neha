//! MCP event data, wire vocabulary, and historical record shapes.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::record::{EventDataError, decode};

/// Decodes and validates the data of `neha.mcp.server.added`.
pub(crate) fn decode_added(data: &serde_json::Value) -> Result<McpServerAdded, EventDataError> {
    let data: McpServerAdded = decode(data)?;
    data.validate()?;
    Ok(data)
}

/// Where an MCP server's credential and tools belong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpScope {
    /// The Admin connected it for the whole Space.
    Space,
    /// A User connected it with their own credential.
    User,
}

/// How an OAuth client authenticates at its authorization server's token
/// endpoint.
///
/// A dynamically registered MCP client is public and authenticates with its
/// `client_id` alone. An Admin or Operator preconfigured client is confidential
/// and carries a `client_secret`, which RFC 6749 lets a client present in the
/// HTTP Basic header or in the form body. The method is recorded with the
/// preconfigured client so a refresh can repeat the exact exchange the sign-in
/// used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum OAuthTokenAuthMethod {
    /// A public client: only the `client_id` is sent.
    #[default]
    None,
    /// A confidential client: the secret travels in the HTTP Basic header.
    ClientSecretBasic,
    /// A confidential client: the secret travels in the form body.
    ClientSecretPost,
}

impl OAuthTokenAuthMethod {
    /// Returns whether this method presents a client secret.
    #[must_use]
    pub const fn presents_secret(self) -> bool {
        matches!(self, Self::ClientSecretBasic | Self::ClientSecretPost)
    }
}

/// The most bytes an OAuth client identifier may take.
pub const MAX_OAUTH_CLIENT_ID_BYTES: usize = 512;
/// The most bytes a preconfigured OAuth client's scopes may take.
pub const MAX_OAUTH_CLIENT_SCOPES_BYTES: usize = 2048;

/// Whether an OAuth client identifier is text the record can hold.
///
/// The identifier is a public value, so the only checks are the ones that keep
/// it from hiding in or breaking the wire: it is not empty, stays inside one
/// line, and carries no control character.
#[must_use]
pub fn valid_oauth_client_id(client_id: &str) -> bool {
    (1..=MAX_OAUTH_CLIENT_ID_BYTES).contains(&client_id.len())
        && !client_id.chars().any(char::is_control)
}

/// Whether a preconfigured client's scope list is text the record can hold.
///
/// A scope list is printable text with no control character; the spaces that
/// separate its scopes are the one whitespace it keeps.
#[must_use]
pub fn valid_oauth_scopes(scopes: &str) -> bool {
    (1..=MAX_OAUTH_CLIENT_SCOPES_BYTES).contains(&scopes.len())
        && !scopes.chars().any(char::is_control)
}

/// The longest name an MCP server may take.
///
/// A tool's model-facing name is `mcp__<server>__<tool>`, and the Model's tool
/// names are at most 64 characters.
pub const MAX_MCP_NAME_BYTES: usize = 32;

/// The most bytes a stdio server's `command` token may take.
pub const MAX_MCP_COMMAND_BYTES: usize = 1024;
/// The most arguments a stdio server may name.
pub const MAX_MCP_ARGS: usize = 128;
/// The most bytes one argument of a stdio server may take.
pub const MAX_MCP_ARG_BYTES: usize = 4096;
/// The most bytes all arguments of a stdio server together may take.
pub const MAX_MCP_ARGS_BYTES: usize = 16 * 1024;
/// The most environment variables a stdio server may configure.
pub const MAX_MCP_ENV: usize = 64;
/// The most bytes one environment variable's name may take.
pub const MAX_MCP_ENV_NAME_BYTES: usize = 128;
/// The most bytes one environment variable's value may take.
pub const MAX_MCP_ENV_VALUE_BYTES: usize = 4096;
/// The most bytes all environment variables of a stdio server together may take.
pub const MAX_MCP_ENV_BYTES: usize = 64 * 1024;
/// The most bytes a stdio server's working directory may take.
pub const MAX_MCP_CWD_BYTES: usize = 4096;

/// How a Space reaches an MCP server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "kebab-case")]
pub enum McpTransport {
    /// MCP Streamable HTTP: a server that runs elsewhere and is reached over
    /// the network.
    StreamableHttp,
    /// MCP over stdio: a subprocess the Space launches on its own machine.
    Stdio,
}

impl McpTransport {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StreamableHttp => "streamable-http",
            Self::Stdio => "stdio",
        }
    }
}

/// A stdio MCP server's launch configuration, as the record holds it.
///
/// The record keeps the package's symbolic form: `${PLUGIN_ROOT}` and
/// `${PLUGIN_DATA}` in `args`, `env`, and `cwd` stand for the plugin root and
/// its data directory when the Space launches the process. `command` and `cwd`
/// are relative to a root the package chose, so they stay meaningful when the
/// home moves; a `cwd` keeps every `..` its expression needs, because only an
/// install or a launch knows the real roots and can decide what a `..` removes.
/// Nothing is launched from this type alone: the install resolves the directory
/// against the roots it publishes, and a launch resolves the two roots again and
/// checks the resolved directory against the root it names.
#[derive(Clone, Debug, PartialEq, Eq, TS)]
#[ts(export_to = "record.ts")]
pub struct StdioServer {
    /// The executable: a bare name the platform resolves, or a path beginning
    /// with `./` under the plugin root.
    pub command: String,
    /// The arguments, as the package wrote them.
    pub args: Vec<String>,
    /// The environment variables the package configures, as it wrote them.
    pub env: std::collections::BTreeMap<String, String>,
    /// The symbolic working directory under its root, `/`-separated; it may
    /// hold the two recognized placeholders and `..` components, and `None`
    /// names the root itself.
    pub cwd: Option<String>,
    /// Whether the working directory hangs from the plugin data directory
    /// rather than the plugin root.
    pub data_cwd: bool,
}

impl StdioServer {
    /// Checks the launch configuration against what the record holds, and
    /// answers the reason it cannot hold it.
    pub fn validate(&self) -> Result<(), String> {
        if normalize_stdio_command(&self.command).as_deref() != Some(self.command.as_str()) {
            return Err(format!(
                "a stdio server's command is a bare executable name, or a `./` path that stays \
                 in the plugin root, at most {MAX_MCP_COMMAND_BYTES} bytes"
            ));
        }
        if self.args.len() > MAX_MCP_ARGS {
            return Err(format!(
                "a stdio server takes at most {MAX_MCP_ARGS} arguments"
            ));
        }
        let mut args_bytes = 0;
        for argument in &self.args {
            if argument.contains('\0') || argument.len() > MAX_MCP_ARG_BYTES {
                return Err(format!(
                    "a stdio server's argument is text without a NUL, at most \
                     {MAX_MCP_ARG_BYTES} bytes"
                ));
            }
            args_bytes += argument.len();
        }
        if args_bytes > MAX_MCP_ARGS_BYTES {
            return Err(format!(
                "a stdio server's arguments take at most {MAX_MCP_ARGS_BYTES} bytes"
            ));
        }
        if self.env.len() > MAX_MCP_ENV {
            return Err(format!(
                "a stdio server configures at most {MAX_MCP_ENV} environment variables"
            ));
        }
        let mut env_bytes = 0;
        for (name, value) in &self.env {
            if !valid_mcp_env_name(name) || name.len() > MAX_MCP_ENV_NAME_BYTES {
                return Err(format!(
                    "a stdio server's environment variable name is \
                     `[A-Za-z_][A-Za-z0-9_]*`, at most {MAX_MCP_ENV_NAME_BYTES} bytes"
                ));
            }
            if value.contains('\0') || value.len() > MAX_MCP_ENV_VALUE_BYTES {
                return Err(format!(
                    "a stdio server's environment variable value is text without a NUL, at most \
                     {MAX_MCP_ENV_VALUE_BYTES} bytes"
                ));
            }
            env_bytes += name.len() + value.len();
        }
        if env_bytes > MAX_MCP_ENV_BYTES {
            return Err(format!(
                "a stdio server's environment takes at most {MAX_MCP_ENV_BYTES} bytes"
            ));
        }
        if let Some(cwd) = &self.cwd
            && !symbolic_working_directory_stays_inside(cwd)
        {
            return Err(format!(
                "a stdio server's working directory is a `/`-separated relative path that \
                 stays in the root its `data_cwd` bit names, at most {MAX_MCP_CWD_BYTES} bytes"
            ));
        }

        Ok(())
    }
}

/// The placeholders a launch expands in a symbolic working directory.
const SYMBOLIC_ROOT_PLACEHOLDERS: [&str; 2] = ["${PLUGIN_ROOT}", "${PLUGIN_DATA}"];

/// Whether a symbolic working directory is text the record can hold.
///
/// The record and the package loader keep the package's expression, not an
/// expanded result: it may hold the two recognized `${...}` placeholders and
/// `..` components, and only an expansion against the real plugin root and
/// plugin data directory says where it lands. The install expands it with the
/// roots it publishes and skips a directory that leaves the root its `data_cwd`
/// bit names; the launch expands it again with the roots it finds and refuses
/// the same escape. So this check is textual and conservative, and it is not the
/// containment decision. The path is `/`-separated and not absolute, its
/// components are plain text — no backslash, control character, or drive/stream
/// separator, because none is a path component on every platform the record may
/// reach — and a `..` that appears before any placeholder may not remove the
/// root itself: it names the root's parent wherever the root is. A `..` after a
/// placeholder may remove a component of the root the placeholder stands for,
/// and the text does not carry how many, so it stays for the install and the
/// launch to judge.
#[must_use]
pub fn symbolic_working_directory_stays_inside(cwd: &str) -> bool {
    if cwd.is_empty() || cwd.len() > MAX_MCP_CWD_BYTES || cwd.starts_with('/') {
        return false;
    }
    if cwd.chars().any(char::is_control) || cwd.contains('\\') {
        return false;
    }
    let mut depth = 0_usize;
    // Once a component holds a placeholder the record cannot know how many
    // components its expansion contributes, so a later `..` is left for the
    // install and the launch; the text checks still run over every component.
    let mut undecidable = false;
    for component in cwd.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if undecidable {
                    continue;
                }
                let Some(remaining) = depth.checked_sub(1) else {
                    return false;
                };
                depth = remaining;
            }
            component => {
                // A drive or stream separator is not one path component on
                // every platform the record may reach: check it on the whole
                // expression, including the part after a placeholder.
                if component.contains(':') {
                    return false;
                }
                if SYMBOLIC_ROOT_PLACEHOLDERS
                    .iter()
                    .any(|placeholder| component.contains(placeholder))
                {
                    undecidable = true;
                }
                depth += 1;
            }
        }
    }

    true
}

/// Normalizes a `/`-separated path relative to one root.
///
/// Answers the path's components with `.` components dropped and `..`
/// components applied, or `None` when the path is not plain text or a `..`
/// would leave the root. The empty answer names the root itself. A stored
/// command is one this function answers unchanged; a working directory keeps
/// its symbolic form, so it may hold placeholders and `..` components and is
/// checked by [`StdioServer::validate`] instead.
#[must_use]
pub fn normalize_relative(path: &str) -> Option<String> {
    if path.chars().any(char::is_control) || path.contains('\\') {
        return None;
    }
    let mut components: Vec<&str> = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            // A drive or stream separator is not one path component: joining
            // it would name another root on some platform.
            component if component.contains(':') => return None,
            component => components.push(component),
        }
    }

    Some(components.join("/"))
}

/// Whether an environment variable may take this name: `[A-Za-z_][A-Za-z0-9_]*`.
#[must_use]
pub fn valid_mcp_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() || first == b'_' => {}
        _ => return false,
    }

    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Normalizes a stdio server's command token: a bare executable name, or a
/// path beginning with `./` that stays in the plugin root.
///
/// Answers the token in the one form the record holds, or `None` when it names
/// no executable token: a shell command line, a path without `./`, an escape
/// from the plugin root, or text that is not plain.
///
/// The package loader reads a command into this form, and the record accepts
/// only the form this function answers unchanged.
#[must_use]
pub fn normalize_stdio_command(command: &str) -> Option<String> {
    if command.is_empty()
        || command.len() > MAX_MCP_COMMAND_BYTES
        || command.chars().any(char::is_control)
    {
        return None;
    }
    if let Some(relative) = command.strip_prefix("./") {
        let relative = normalize_relative(relative)?;

        return (!relative.is_empty()).then(|| format!("./{relative}"));
    }
    // A bare executable name is one token the platform's search resolves. Any
    // other character is shell syntax or another path.
    let bare = command
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'));

    (bare && !command.starts_with('.')).then(|| command.to_owned())
}

/// The data of `neha.mcp.server.added`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerAdded {
    /// The server.
    pub server: Id,
    /// Its name, unique in the Space.
    pub name: String,
    /// The address it speaks Streamable HTTP at, when it is an HTTP server.
    ///
    /// A record written before stdio servers were supported always carries
    /// one; a stdio server carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The executable a stdio server launches, when it is a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A stdio server's arguments, with `${PLUGIN_ROOT}` and `${PLUGIN_DATA}`
    /// left for the launch to expand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// A stdio server's environment, with the placeholders left for the launch
    /// to expand.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// A stdio server's working directory under its root, `/`-separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether a stdio server's working directory hangs from the plugin data
    /// directory rather than the plugin root.
    #[serde(default)]
    pub data_cwd: bool,
    /// Where its credential belongs.
    pub scope: McpScope,
    /// The User it belongs to, when its scope is one User's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<Id>,
    /// The account that connected it.
    pub by: Id,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Id>,
    /// The fixed headers the package configures, which are visible data.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
}

impl McpServerAdded {
    /// Whether a token is one this Space stores as an MCP credential.
    ///
    /// The alphabet is the one a bearer token takes (RFC 6750 `b64token`), so
    /// a token cannot hide from a text search through JSON string escaping.
    #[must_use]
    pub fn valid_credential(token: &str) -> bool {
        let bytes = token.as_bytes();
        if bytes.is_empty() || bytes.len() > 8192 {
            return false;
        }
        // RFC 6750: one or more token-alphabet characters, then zero or more
        // trailing `=` padding characters.
        let body: &[u8] = match bytes.iter().rposition(|byte| *byte != b'=') {
            Some(last) => &bytes[..=last],
            None => return false,
        };
        body.iter().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
        })
    }

    /// Whether the name follows the Plugin naming rule.
    #[must_use]
    pub fn valid_name(name: &str) -> bool {
        let bytes = name.as_bytes();
        (1..=MAX_MCP_NAME_BYTES).contains(&bytes.len())
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
    }

    /// Whether the address is one a Space calls.
    ///
    /// A server runs elsewhere and is reached over HTTPS, or over HTTP only
    /// when the caller is the Space's own loopback.
    #[must_use]
    pub fn valid_url(url: &str) -> bool {
        if url.len() > 2048
            || url
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
            || url.contains('\\')
            || url.contains('#')
        {
            return false;
        }
        let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
            ("https", rest)
        } else if let Some(rest) = url.strip_prefix("http://") {
            ("http", rest)
        } else {
            return false;
        };
        // The authority ends where the path or the query begins.
        let authority = rest.split(['/', '?']).next().unwrap_or_default();
        // Userinfo would put a credential in the record.
        if authority.is_empty() || authority.contains('@') {
            return false;
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            // A bracketed IPv6 host names its port after the closing bracket.
            let Some((host, rest)) = bracketed.split_once(']') else {
                return false;
            };
            let port = if rest.is_empty() {
                None
            } else if let Some(port) = rest.strip_prefix(':') {
                Some(port)
            } else {
                return false;
            };
            (format!("[{host}]"), port)
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            (host.to_owned(), Some(port))
        } else {
            (authority.to_owned(), None)
        };
        if let Some(port) = port
            && (port.is_empty()
                || port.len() > 5
                || !port.bytes().all(|byte| byte.is_ascii_digit())
                || port.parse::<u16>().is_err()
                || port.parse::<u16>() == Ok(0))
        {
            return false;
        }
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let host = host.as_str();
        if host.is_empty() {
            return false;
        }
        let loopback = matches!(host, "localhost" | "127.0.0.1" | "::1");
        if scheme == "http" && !loopback {
            return false;
        }
        if host.contains(':') {
            return host.parse::<std::net::Ipv6Addr>().is_ok();
        }
        let labels: Vec<&str> = host.split('.').collect();
        labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
    }

    /// Whether the address may be offered for one-tap adding from a conversation.
    ///
    /// This is [`Self::valid_url`] narrowed to what an action Card may carry
    /// and show: at most 512 bytes, with no query, fragment, userinfo, control
    /// or bidi-spoofing character, or whitespace. The `@` of userinfo is
    /// refused in the authority only, so a path may still name an `@org`. Any
    /// display name is validated separately.
    #[must_use]
    pub fn valid_conversation_url(url: &str) -> bool {
        url.len() <= 512
            && !url.contains('?')
            && Self::valid_url(url)
            && !url.chars().any(|character| {
                crate::record::is_bidi_or_zero_width(character)
                    || matches!(character, '\u{200C}' | '\u{200D}')
            })
    }

    /// Returns how this Space reaches the server, or why its data names no one
    /// transport.
    ///
    /// A server is reached one way: a `url` over Streamable HTTP, or a
    /// `command` launched as a subprocess. The fields of the other transport
    /// stay empty.
    pub fn transport(&self) -> Result<McpTransport, EventDataError> {
        match (self.url.is_some(), self.command.is_some()) {
            (true, false) => {
                if !self.args.is_empty()
                    || !self.env.is_empty()
                    || self.cwd.is_some()
                    || self.data_cwd
                {
                    return Err(EventDataError::Data(
                        "an HTTP MCP server names one transport".to_owned(),
                    ));
                }
                Ok(McpTransport::StreamableHttp)
            }
            (false, true) => {
                if !self.headers.is_empty() {
                    return Err(EventDataError::Data(
                        "a stdio MCP server configures no HTTP headers".to_owned(),
                    ));
                }
                Ok(McpTransport::Stdio)
            }
            _ => Err(EventDataError::Data(
                "an MCP server names one transport: a `url`, or a `command`".to_owned(),
            )),
        }
    }

    /// The launch configuration, when this server is a stdio server.
    #[must_use]
    pub fn stdio(&self) -> Option<StdioServer> {
        self.command.as_ref().map(|command| StdioServer {
            command: command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            cwd: self.cwd.clone(),
            data_cwd: self.data_cwd,
        })
    }

    /// Checks the data against what a server may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !Self::valid_name(&self.name) {
            return Err(EventDataError::Data(format!(
                "an MCP server name is 1 to {MAX_MCP_NAME_BYTES} letters, digits, or hyphens"
            )));
        }
        match self.transport()? {
            McpTransport::StreamableHttp => {
                if !self.url.as_deref().is_some_and(Self::valid_url) {
                    return Err(EventDataError::Data(
                        "an MCP server's address is https, or http on the Space's own loopback"
                            .to_owned(),
                    ));
                }
            }
            McpTransport::Stdio => match self.stdio() {
                Some(stdio) => stdio.validate().map_err(EventDataError::Data)?,
                None => {
                    return Err(EventDataError::Data(
                        "a stdio MCP server names its command".to_owned(),
                    ));
                }
            },
        }
        match self.scope {
            McpScope::Space if self.user.is_some() => {
                return Err(EventDataError::Data(
                    "a server the Space connected belongs to no User".to_owned(),
                ));
            }
            McpScope::User if self.user.is_none() => {
                return Err(EventDataError::Data(
                    "a server a User connected names its User".to_owned(),
                ));
            }
            _ => {}
        }

        Ok(())
    }
}

/// The data of `neha.mcp.server.updated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerUpdated {
    /// The server.
    pub server: Id,
    /// Its new address, when the address changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Its new fixed headers, when the HTTP configuration changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<std::collections::BTreeMap<String, String>>,
    /// Its new executable, when the stdio configuration changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A stdio server's complete new arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// A stdio server's complete new environment.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// A stdio server's complete new working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether the new working directory hangs from the plugin data directory.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub data_cwd: bool,
    /// Whether the update replaced its credential.
    pub credential: bool,
    /// The account that changed it.
    pub by: Id,
    /// Where the credential the update names belongs, when the writer knew it.
    ///
    /// The payload names no person, so the event stream uses this to decide
    /// whether every member may see the change: only a Space credential's
    /// change is every member's. A personal credential attached to a Space
    /// server records [`McpScope::User`], so the stream never broadcasts who
    /// attached it. The projection ignores this field: it describes the
    /// credential change, not the server's own scope. A record written before
    /// this field has none and stays its author's.
    #[serde(default)]
    pub scope: Option<McpScope>,
    /// The Bot whose own credential this update set or cleared, when the
    /// update belongs to a Bot identity rather than a User's slot.
    ///
    /// The event stream uses its presence to keep a Bot credential clear
    /// visible to the Bot's owner and shared readers instead of mistaking it
    /// for the Admin-only notice that a retired Space-shared credential was
    /// cleared. The projection ignores this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
}

/// The data of `neha.mcp.server.auth_required`.
///
/// A package may ship a server whose anonymous handshake and tool list
/// succeed while every tool call still needs a bearer, as Gmail's personal
/// endpoint does. The declaration travels as its own Presentation event, so a
/// reader that predates it keeps the server it already read instead of
/// refusing a newer `mcp.server.added` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerAuthRequired {
    /// The server the package declared.
    pub server: Id,
    /// Whether the server requires a sign-in before its tools are usable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auth_required: bool,
    /// The server's scope, so the broadcast audience follows the same rule as
    /// the server addition that precedes this declaration.
    pub scope: McpScope,
}

/// The data of `neha.mcp.oauth_client.set`.
///
/// It records the public half of the OAuth client an Admin preconfigured for a
/// server, or a member preconfigured for their own sign-in on a Space server:
/// the identifier and scope every reader may see, and whether the Vault holds
/// the matching secret. The secret never enters the record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpOAuthClientSet {
    /// The server the client belongs to.
    pub server: Id,
    /// The client identifier the authorization server issued.
    pub client_id: String,
    /// Whether the Vault holds this client's secret.
    pub has_secret: bool,
    /// How the client authenticates at the token endpoint.
    pub auth_method: OAuthTokenAuthMethod,
    /// The scope the client asks for; absent asks for what discovery names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
    /// Whether the authorization and token requests carry the RFC 8707
    /// `resource`.
    ///
    /// A standard MCP authorization server requires it. A record written before
    /// this field decodes as true, preserving the standard exchange.
    #[serde(default = "default_send_resource")]
    pub send_resource: bool,
    /// The account that configured it.
    pub by: Id,
    /// One identifier for this configuration write.
    ///
    /// A sign-in that started under a previous write refuses to commit when
    /// this value changed, even if the public fields were set back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<Id>,
    /// Where the server's credential belongs.
    ///
    /// The event stream uses this to decide whether every member may see the
    /// configuration: only a Space server's client is every member's. The
    /// projection never trusts it over the server the record already holds.
    pub scope: McpScope,
    /// The member whose personal override this event sets on a Space server.
    ///
    /// `None` targets the server-level client (a Space server's shared client,
    /// or a personal server's owner client).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<Id>,
}

/// The default of [`McpOAuthClientSet::send_resource`]: the RFC 8707 parameter
/// travels unless a configuration turns it off.
const fn default_send_resource() -> bool {
    true
}

impl McpOAuthClientSet {
    /// Checks the recorded half against what a preconfigured client may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !valid_oauth_client_id(&self.client_id) {
            return Err(EventDataError::Data(format!(
                "an OAuth client id is 1 to {MAX_OAUTH_CLIENT_ID_BYTES} printable bytes"
            )));
        }
        if let Some(scopes) = &self.scopes
            && !valid_oauth_scopes(scopes)
        {
            return Err(EventDataError::Data(format!(
                "an OAuth client's scopes are 1 to {MAX_OAUTH_CLIENT_SCOPES_BYTES} printable bytes"
            )));
        }
        if self.has_secret != self.auth_method.presents_secret() {
            return Err(EventDataError::Data(
                "a client reports a secret exactly when it authenticates with one".to_owned(),
            ));
        }
        if let Some(user) = self.user
            && (user != self.by || self.scope != McpScope::User)
        {
            return Err(EventDataError::Data(
                "a personal OAuth client is configured by its account for one User".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.mcp.oauth_client.cleared`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpOAuthClientCleared {
    /// The server whose client was removed.
    pub server: Id,
    /// The account that removed it.
    pub by: Id,
    /// Where the server's credential belonged, so the event stream can decide
    /// whether every member may see the removal.
    pub scope: McpScope,
    /// The member whose personal override this event clears on a Space server.
    ///
    /// `None` targets the server-level client (a Space server's shared client,
    /// or a personal server's owner client).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<Id>,
}

impl McpOAuthClientCleared {
    /// Checks the recorded half against what a personal removal may name.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if let Some(user) = self.user
            && (user != self.by || self.scope != McpScope::User)
        {
            return Err(EventDataError::Data(
                "a personal OAuth client is cleared by its account for one User".to_owned(),
            ));
        }

        Ok(())
    }
}

impl McpServerUpdated {
    /// Checks the configuration fields without knowing the server's old values.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.bot.is_some() {
            if self.scope != Some(McpScope::Space) {
                return Err(EventDataError::Data(
                    "a Bot MCP credential belongs to a Space server".to_owned(),
                ));
            }
            if self.url.is_some()
                || self.command.is_some()
                || self
                    .headers
                    .as_ref()
                    .is_some_and(|headers| !headers.is_empty())
            {
                return Err(EventDataError::Data(
                    "a Bot MCP credential update carries no server configuration".to_owned(),
                ));
            }
        }
        match (self.url.as_ref(), self.command.as_ref()) {
            (Some(url), None) => {
                if !McpServerAdded::valid_url(url) {
                    return Err(EventDataError::Data(
                        "an MCP server's address is https, or http on the Space's own loopback"
                            .to_owned(),
                    ));
                }
                if !self.args.is_empty()
                    || !self.env.is_empty()
                    || self.cwd.is_some()
                    || self.data_cwd
                {
                    return Err(EventDataError::Data(
                        "an HTTP MCP server names one transport".to_owned(),
                    ));
                }
            }
            (None, Some(command)) => {
                if self
                    .headers
                    .as_ref()
                    .is_some_and(|headers| !headers.is_empty())
                {
                    return Err(EventDataError::Data(
                        "a stdio MCP server configures no HTTP headers".to_owned(),
                    ));
                }
                StdioServer {
                    command: command.clone(),
                    args: self.args.clone(),
                    env: self.env.clone(),
                    cwd: self.cwd.clone(),
                    data_cwd: self.data_cwd,
                }
                .validate()
                .map_err(EventDataError::Data)?;
            }
            (None, None) => {
                if !self.args.is_empty()
                    || !self.env.is_empty()
                    || self.cwd.is_some()
                    || self.data_cwd
                {
                    return Err(EventDataError::Data(
                        "an MCP server's stdio configuration names its command".to_owned(),
                    ));
                }
            }
            (Some(_), Some(_)) => {
                return Err(EventDataError::Data(
                    "an MCP server names one transport: a `url`, or a `command`".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// The data of `neha.mcp.server.removed`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerRemoved {
    /// The server.
    pub server: Id,
    /// Where the server's credential belonged, when the writer knew it.
    ///
    /// The payload names no person, so the event stream uses this to decide
    /// whether every member may see the removal: only a Space-wide server's
    /// removal is every member's. A record written before this field has none
    /// and stays its author's.
    #[serde(default)]
    pub scope: Option<McpScope>,
}

/// The data of `neha.bot.mcp.enabled`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotMcpEnabled {
    /// The Bot.
    pub bot: Id,
    /// The server whose tools it may call.
    pub server: Id,
}

/// The data of `neha.bot.mcp.disabled`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotMcpDisabled {
    /// The Bot.
    pub bot: Id,
    /// The server it may no longer call.
    pub server: Id,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Id;
    use crate::record::{EventData, EventKind};

    #[test]
    fn a_credential_holds_only_what_a_bearer_token_takes() {
        for token in [
            "a",
            "abc",
            "token-1",
            "a.b_c~d+e/f==",
            "A1",
            "x=",
            "x==",
            "x===",
        ] {
            assert!(McpServerAdded::valid_credential(token), "{token}");
        }
        // The token alphabet comes first; padding only ends a token.
        for token in [
            "",
            "=",
            "==",
            "===",
            "a=b",
            "two words",
            "quote\"inside",
            "back\\slash",
            "line\nbreak",
            "###",
        ] {
            assert!(!McpServerAdded::valid_credential(token), "{token}");
        }
    }

    #[test]
    fn a_server_url_names_an_address_this_space_may_call() {
        for url in [
            "https://example.com/mcp",
            "https://example.com/mcp?key=1",
            "https://mcp.example.com:8443",
            "https://[2001:db8::1]/mcp",
            "http://localhost:8080/mcp",
            "http://127.0.0.1/mcp",
            "http://[::1]:9000/mcp",
            "https://single",
        ] {
            assert!(McpServerAdded::valid_url(url), "{url}");
        }
        for url in [
            "",
            "ftp://example.com/mcp",
            "https://",
            "https://user:token@example.com/mcp",
            "https://example.com/mcp#fragment",
            "https://example.com/mcp\\path",
            "http://example.com/mcp",
            "http://localhost:0/mcp",
            "http://localhost:port/mcp",
            "https://exa mple.com/mcp",
            "https://-example.com/mcp",
            "https://example..com/mcp",
        ] {
            assert!(!McpServerAdded::valid_url(url), "{url}");
        }
    }

    #[test]
    fn a_conversation_url_is_short_and_shows_no_query_fragment_or_credentials() {
        let base = "https://example.com/";
        let longest = format!("{base}{}", "a".repeat(512 - base.len()));
        assert_eq!(longest.len(), 512);
        assert!(McpServerAdded::valid_conversation_url(&longest));
        let too_long = format!("{base}{}", "a".repeat(513 - base.len()));
        assert_eq!(too_long.len(), 513);
        assert!(!McpServerAdded::valid_conversation_url(&too_long));

        for url in [
            "",
            "https://example.com/mcp?key=1",
            "https://example.com/mcp#fragment",
            "https://user:token@example.com/mcp",
            "https://example.com/mcp\n",
            "https://example.com/mcp\u{7}",
            "https://example.com/mcp\u{202E}",
            "https://example.com/mcp\u{200B}",
            "http://example.com/mcp",
        ] {
            assert!(!McpServerAdded::valid_conversation_url(url), "{url}");
        }
        for url in [
            "https://example.com/mcp",
            "http://localhost:8080/mcp",
            "https://example.com/@org/name/mcp",
        ] {
            assert!(McpServerAdded::valid_conversation_url(url), "{url}");
        }
    }

    #[test]
    fn a_stdio_server_round_trips_and_an_http_record_still_decodes() {
        let server = Id::new();
        let by = Id::new();
        let stdio = McpServerAdded {
            server,
            name: "docs".to_owned(),
            url: None,
            command: Some("./bin/server".to_owned()),
            args: vec!["--data".to_owned(), "${PLUGIN_DATA}/docs".to_owned()],
            env: [("CONFIG".to_owned(), "${PLUGIN_ROOT}/config.json".to_owned())]
                .into_iter()
                .collect(),
            cwd: Some("work".to_owned()),
            data_cwd: true,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };
        stdio.validate().unwrap();
        assert_eq!(stdio.transport().unwrap(), McpTransport::Stdio);
        // A view names the transport the way `mcp_list` answers it.
        assert_eq!(
            serde_json::to_value(McpTransport::Stdio).unwrap(),
            serde_json::json!("stdio")
        );
        assert_eq!(
            serde_json::to_value(McpTransport::StreamableHttp).unwrap(),
            serde_json::json!("streamable-http")
        );
        assert_eq!(stdio.stdio().unwrap().cwd.as_deref(), Some("work"));
        assert!(stdio.stdio().unwrap().data_cwd);

        let value = serde_json::to_value(&stdio).unwrap();
        assert!(value.get("url").is_none(), "a stdio server carries no url");
        assert_eq!(value["command"], serde_json::json!("./bin/server"));
        assert_eq!(value["data_cwd"], serde_json::json!(true));
        assert_eq!(
            EventKind::McpServerAdded.decode(&value).unwrap(),
            EventData::McpServerAdded(stdio.clone())
        );

        // A record written before stdio servers were supported still decodes
        // and validates: its `url` is the one transport.
        let old = serde_json::json!({
            "server": server,
            "name": "docs",
            "url": "https://example.com/mcp",
            "scope": "space",
            "by": by,
        });
        let EventData::McpServerAdded(old) = EventKind::McpServerAdded.decode(&old).unwrap() else {
            panic!("the data is a server addition");
        };
        assert_eq!(old.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(old.command, None);
        assert!(old.args.is_empty());
        assert!(old.env.is_empty());
        assert_eq!(old.cwd, None);
        assert!(!old.data_cwd);
        assert_eq!(old.transport().unwrap(), McpTransport::StreamableHttp);

        // A record that names no working directory works in the plugin root.
        let root = serde_json::json!({
            "server": Id::new(),
            "name": "docs",
            "command": "npx",
            "scope": "space",
            "by": by,
        });
        let EventData::McpServerAdded(root) = EventKind::McpServerAdded.decode(&root).unwrap()
        else {
            panic!("the data is a server addition");
        };
        let stdio = root.stdio().unwrap();
        assert_eq!(stdio.cwd, None);
        assert!(!stdio.data_cwd);
    }

    #[test]
    fn a_server_names_exactly_one_transport() {
        let server = Id::new();
        let by = Id::new();
        for fields in [
            // Neither a `url` nor a `command`.
            serde_json::json!({}),
            // Both at once.
            serde_json::json!({"url": "https://example.com/mcp", "command": "npx"}),
            // The fields of the other transport.
            serde_json::json!({"url": "https://example.com/mcp", "args": ["--data"]}),
            serde_json::json!({"url": "https://example.com/mcp", "env": {"A": "b"}}),
            serde_json::json!({"url": "https://example.com/mcp", "cwd": "work"}),
            serde_json::json!({"url": "https://example.com/mcp", "data_cwd": true}),
            serde_json::json!({"command": "npx", "headers": {"X-Tenant": "public"}}),
        ] {
            let mut value = serde_json::json!({
                "server": server,
                "name": "docs",
                "scope": "space",
                "by": by,
            });
            for (field, configured) in fields.as_object().unwrap() {
                value[field] = configured.clone();
            }
            assert!(
                EventKind::McpServerAdded.decode(&value).is_err(),
                "{fields} must name one transport"
            );
        }
    }

    #[test]
    fn a_symbolic_working_directory_may_keep_placeholders_and_parents() {
        let by = Id::new();
        let server = |cwd: &str, data_cwd: bool| McpServerAdded {
            server: Id::new(),
            name: "docs".to_owned(),
            url: None,
            command: Some("npx".to_owned()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: Some(cwd.to_owned()),
            data_cwd,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };

        // The record keeps the package's symbolic expression: an install and a
        // launch expand the two placeholders against the real roots, and only
        // that expansion says what a `..` removes. A `..` after a placeholder
        // may remove a component of the root the placeholder stands for, whose
        // component count the text does not carry, so it stays for the install
        // and the launch to judge.
        for cwd in [
            "work",
            "a/../b",
            "a/${PLUGIN_ROOT}/../b",
            "cache${PLUGIN_DATA}",
            "${PLUGIN_ROOT}/../../work",
            "${PLUGIN_DATA}/a/${PLUGIN_ROOT}/../../..",
            "./work",
            "a/./b",
            "a/..",
        ] {
            server(cwd, true)
                .validate()
                .unwrap_or_else(|error| panic!("`{cwd}` is a symbolic working directory: {error}"));
        }
    }

    #[test]
    fn a_stdio_command_is_one_executable_token() {
        let by = Id::new();
        let server = |command: &str| McpServerAdded {
            server: Id::new(),
            name: "docs".to_owned(),
            url: None,
            command: Some(command.to_owned()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: None,
            data_cwd: false,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };
        for command in [
            "npx",
            "python3.12",
            "my-tool",
            "tool_x",
            "./bin/server",
            "./server",
        ] {
            server(command)
                .validate()
                .unwrap_or_else(|error| panic!("`{command}` is a command token: {error}"));
        }
        for command in [
            "",
            "bin/server",
            "/bin/server",
            "./",
            "./bin//server",
            "./bin/../server",
            "./../server",
            ".hidden",
            "..",
            "a b",
            "npx;rm -rf /",
            "npx&&cat",
            "npx|cat",
            "$SHELL",
            "a\\b",
        ] {
            assert!(
                server(command).validate().is_err(),
                "`{command}` must not name a command"
            );
        }
    }

    #[test]
    fn a_stdio_server_is_bounded() {
        let by = Id::new();
        let stdio = || McpServerAdded {
            server: Id::new(),
            name: "docs".to_owned(),
            url: None,
            command: Some("npx".to_owned()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: None,
            data_cwd: false,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };
        let mut edge = stdio();
        edge.command = Some("a".repeat(MAX_MCP_COMMAND_BYTES));
        edge.args = vec!["a".repeat(MAX_MCP_ARG_BYTES); MAX_MCP_ARGS_BYTES / MAX_MCP_ARG_BYTES];
        edge.validate().unwrap();

        let cases = [
            ("a command above its bound", {
                let mut server = stdio();
                server.command = Some("a".repeat(MAX_MCP_COMMAND_BYTES + 1));
                server
            }),
            ("arguments above their count", {
                let mut server = stdio();
                server.args = vec!["a".to_owned(); MAX_MCP_ARGS + 1];
                server
            }),
            ("an argument above its bound", {
                let mut server = stdio();
                server.args = vec!["a".repeat(MAX_MCP_ARG_BYTES + 1)];
                server
            }),
            ("arguments above their total", {
                let mut server = stdio();
                server.args =
                    vec!["a".repeat(MAX_MCP_ARG_BYTES); MAX_MCP_ARGS_BYTES / MAX_MCP_ARG_BYTES + 1];
                server
            }),
            ("an environment above its count", {
                let mut server = stdio();
                for index in 0..=MAX_MCP_ENV {
                    server.env.insert(format!("A{index}"), "b".to_owned());
                }
                server
            }),
            ("an environment value above its bound", {
                let mut server = stdio();
                server
                    .env
                    .insert("A".to_owned(), "a".repeat(MAX_MCP_ENV_VALUE_BYTES + 1));
                server
            }),
            ("an environment above its total", {
                let mut server = stdio();
                for index in 0..MAX_MCP_ENV {
                    server
                        .env
                        .insert(format!("A{index}"), "a".repeat(MAX_MCP_ENV_VALUE_BYTES));
                }
                server
            }),
            ("an environment name that is not one", {
                let mut server = stdio();
                server.env.insert("A-B".to_owned(), "b".to_owned());
                server
            }),
            ("a working directory that leaves its root", {
                let mut server = stdio();
                server.cwd = Some("../work".to_owned());
                server
            }),
            ("a working directory that pops above its root", {
                let mut server = stdio();
                server.cwd = Some("a/../../b".to_owned());
                server
            }),
            ("a working directory that is not relative", {
                let mut server = stdio();
                server.cwd = Some("/work".to_owned());
                server
            }),
            ("a working directory with a path separator", {
                let mut server = stdio();
                server.cwd = Some("a\\b".to_owned());
                server
            }),
            ("a working directory with a control character", {
                let mut server = stdio();
                server.cwd = Some("a\u{0}b".to_owned());
                server
            }),
            (
                "a working directory with a separator after a placeholder",
                {
                    let mut server = stdio();
                    server.cwd = Some("${PLUGIN_ROOT}/after:bad".to_owned());
                    server
                },
            ),
        ];
        for (reason, server) in cases {
            assert!(server.validate().is_err(), "{reason} is refused");
        }
    }

    #[test]
    fn a_shared_mcp_change_carries_its_scope_and_an_old_one_still_decodes() {
        let server = Id::new();
        let by = Id::new();
        // A record written before the scope field has none: it still decodes,
        // and the stream keeps it the author's.
        let old = serde_json::json!({
            "server": server,
            "url": null,
            "credential": true,
            "by": by,
        });
        let EventData::McpServerUpdated(updated) =
            EventKind::McpServerUpdated.decode(&old).unwrap()
        else {
            panic!("the data is a server update");
        };
        assert_eq!(updated.scope, None);
        for (scope, expected) in [("space", McpScope::Space), ("user", McpScope::User)] {
            let mut value = old.clone();
            value["scope"] = serde_json::json!(scope);
            let EventData::McpServerUpdated(updated) =
                EventKind::McpServerUpdated.decode(&value).unwrap()
            else {
                panic!("the data is a server update");
            };
            assert_eq!(updated.scope, Some(expected));
        }
        let mut unknown = old.clone();
        unknown["scope"] = serde_json::json!("somewhere");
        assert!(EventKind::McpServerUpdated.decode(&unknown).is_err());

        // A Bot credential update carries the Bot it belongs to; an older
        // record without it decodes as absent, and a Bot update requires a
        // Space scope.
        let bot = Id::new();
        let mut with_bot = old.clone();
        with_bot["scope"] = serde_json::json!("space");
        with_bot["bot"] = serde_json::json!(bot);
        let EventData::McpServerUpdated(updated) =
            EventKind::McpServerUpdated.decode(&with_bot).unwrap()
        else {
            panic!("the data is a server update");
        };
        assert_eq!(updated.bot, Some(bot));
        assert_eq!(updated.scope, Some(McpScope::Space));
        let mut wrong_scope = with_bot.clone();
        wrong_scope["scope"] = serde_json::json!("user");
        assert!(EventKind::McpServerUpdated.decode(&wrong_scope).is_err());

        let removed = serde_json::json!({"server": server});
        let EventData::McpServerRemoved(removal) =
            EventKind::McpServerRemoved.decode(&removed).unwrap()
        else {
            panic!("the data is a server removal");
        };
        assert_eq!(removal.scope, None);
        let mut shared = removed.clone();
        shared["scope"] = serde_json::json!("space");
        let EventData::McpServerRemoved(removal) =
            EventKind::McpServerRemoved.decode(&shared).unwrap()
        else {
            panic!("the data is a server removal");
        };
        assert_eq!(removal.scope, Some(McpScope::Space));
    }

    #[test]
    fn an_oauth_client_change_records_only_its_public_half() {
        let server = Id::new();
        let by = Id::new();
        let value = serde_json::json!({
            "server": server,
            "client_id": "client-1.apps.example.com",
            "has_secret": true,
            "auth_method": "client_secret_basic",
            "scopes": "mail.read mail.send",
            "by": by,
            "scope": "space",
        });
        let EventData::McpOAuthClientSet(set) =
            EventKind::McpOAuthClientSet.decode(&value).unwrap()
        else {
            panic!("the data is an OAuth client configuration");
        };
        assert_eq!(set.server, server);
        assert_eq!(set.client_id, "client-1.apps.example.com");
        assert!(set.has_secret);
        assert_eq!(set.auth_method, OAuthTokenAuthMethod::ClientSecretBasic);
        assert_eq!(set.scopes.as_deref(), Some("mail.read mail.send"));
        assert!(
            set.send_resource,
            "an event written before the switch keeps sending the resource"
        );
        assert_eq!(set.by, by);
        assert_eq!(set.scope, McpScope::Space);
        assert_eq!(
            set.user, None,
            "a historical event written before personal overrides has no user"
        );
        set.validate().unwrap();
        assert_eq!(
            EventKind::McpOAuthClientSet.as_str(),
            "neha.mcp.oauth_client.set"
        );

        // The configured client round-trips through the data union unchanged.
        assert_eq!(
            EventKind::McpOAuthClientSet
                .decode(&serde_json::to_value(&set).unwrap())
                .unwrap(),
            EventData::McpOAuthClientSet(set.clone())
        );
        // A public client carries no secret and authenticates with its id.
        let public = serde_json::json!({
            "server": server,
            "client_id": "public-client",
            "has_secret": false,
            "auth_method": "none",
            "by": by,
            "scope": "user",
        });
        let EventData::McpOAuthClientSet(public) =
            EventKind::McpOAuthClientSet.decode(&public).unwrap()
        else {
            panic!("the data is an OAuth client configuration");
        };
        assert_eq!(public.scopes, None);
        assert!(public.send_resource);
        assert_eq!(public.scope, McpScope::User);

        // A configuration that turns the resource off round-trips its choice.
        let mut without_resource = value.clone();
        without_resource["send_resource"] = serde_json::json!(false);
        let EventData::McpOAuthClientSet(without_resource) = EventKind::McpOAuthClientSet
            .decode(&without_resource)
            .unwrap()
        else {
            panic!("the data is an OAuth client configuration");
        };
        assert!(!without_resource.send_resource);
        assert_eq!(
            EventKind::McpOAuthClientSet
                .decode(&serde_json::to_value(&without_resource).unwrap())
                .unwrap(),
            EventData::McpOAuthClientSet(without_resource)
        );

        // The secret is not part of the payload: a writer that tries to record
        // one is refused rather than silently stripped.
        let mut with_secret = value.clone();
        with_secret["client_secret"] = serde_json::json!("shhh");
        assert!(EventKind::McpOAuthClientSet.decode(&with_secret).is_err());

        let cleared = serde_json::json!({
            "server": server,
            "by": by,
            "scope": "space",
        });
        let EventData::McpOAuthClientCleared(cleared) =
            EventKind::McpOAuthClientCleared.decode(&cleared).unwrap()
        else {
            panic!("the data is an OAuth client removal");
        };
        assert_eq!(cleared.server, server);
        assert_eq!(cleared.by, by);
        assert_eq!(
            cleared.user, None,
            "a historical clear written before personal overrides has no user"
        );
        assert_eq!(
            EventKind::McpOAuthClientCleared.as_str(),
            "neha.mcp.oauth_client.cleared"
        );
    }

    #[test]
    fn an_oauth_client_change_is_bounded_and_reports_its_secret_exactly() {
        let server = Id::new();
        let by = Id::new();
        let set = |client_id: &str, has_secret: bool, method: &str, scopes: Option<&str>| {
            let mut value = serde_json::json!({
                "server": server,
                "client_id": client_id,
                "has_secret": has_secret,
                "auth_method": method,
                "by": by,
                "scope": "space",
            });
            if let Some(scopes) = scopes {
                value["scopes"] = serde_json::json!(scopes);
            }
            EventKind::McpOAuthClientSet.decode(&value)
        };
        // The boundaries hold.
        set(
            &"a".repeat(MAX_OAUTH_CLIENT_ID_BYTES),
            true,
            "client_secret_basic",
            None,
        )
        .unwrap();
        set(
            "client",
            true,
            "client_secret_post",
            Some(&"a".repeat(MAX_OAUTH_CLIENT_SCOPES_BYTES)),
        )
        .unwrap();
        for value in [
            set("", false, "none", None),
            set(
                &"a".repeat(MAX_OAUTH_CLIENT_ID_BYTES + 1),
                false,
                "none",
                None,
            ),
            set("line\nbreak", false, "none", None),
            set("client", true, "client_secret_basic", Some("")),
            set(
                "client",
                true,
                "client_secret_basic",
                Some(&"a".repeat(MAX_OAUTH_CLIENT_SCOPES_BYTES + 1)),
            ),
            set(
                "client",
                true,
                "client_secret_basic",
                Some("tab\tseparated"),
            ),
            // A recorded secret must match the recorded method.
            set("client", true, "none", None),
            set("client", false, "client_secret_basic", None),
        ] {
            assert!(value.is_err(), "the invalid configuration must be refused");
        }
        // The scope must be one a server's credential belongs to.
        let unowned = serde_json::json!({
            "server": server,
            "client_id": "client",
            "has_secret": false,
            "auth_method": "none",
            "by": by,
            "scope": "everyone",
        });
        assert!(EventKind::McpOAuthClientSet.decode(&unowned).is_err());
    }

    #[test]
    fn a_personal_oauth_client_event_names_its_own_account() {
        let server = Id::new();
        let alice = Id::new();
        let bob = Id::new();
        let set = |by: Id, user: Option<Id>, scope: &str| {
            let mut value = serde_json::json!({
                "server": server,
                "client_id": "personal-client",
                "has_secret": false,
                "auth_method": "none",
                "by": by,
                "scope": scope,
            });
            if let Some(user) = user {
                value["user"] = serde_json::json!(user);
            }
            EventKind::McpOAuthClientSet.decode(&value)
        };
        let EventData::McpOAuthClientSet(decoded) = set(alice, Some(alice), "user").unwrap() else {
            panic!("the data is a personal OAuth client configuration");
        };
        assert_eq!(decoded.user, Some(alice));
        assert_eq!(decoded.scope, McpScope::User);
        let wire = serde_json::to_value(&decoded).unwrap();
        assert_eq!(wire["user"], serde_json::json!(alice));

        // The override belongs to its author and only to a User-scoped event.
        assert!(set(alice, Some(bob), "user").is_err());
        assert!(set(alice, Some(alice), "space").is_err());

        let cleared = serde_json::json!({
            "server": server,
            "by": alice,
            "scope": "user",
            "user": alice,
        });
        let EventData::McpOAuthClientCleared(cleared) =
            EventKind::McpOAuthClientCleared.decode(&cleared).unwrap()
        else {
            panic!("the data is a personal OAuth client removal");
        };
        assert_eq!(cleared.user, Some(alice));
        let mut wrong_by = serde_json::json!({
            "server": server,
            "by": alice,
            "scope": "user",
            "user": bob,
        });
        assert!(EventKind::McpOAuthClientCleared.decode(&wrong_by).is_err());
        wrong_by["user"] = serde_json::json!(alice);
        wrong_by["scope"] = serde_json::json!("space");
        assert!(EventKind::McpOAuthClientCleared.decode(&wrong_by).is_err());
    }

    #[test]
    fn a_server_update_replaces_http_and_stdio_configuration() {
        let server = Id::new();
        let by = Id::new();
        let http = serde_json::json!({
            "server": server,
            "url": "https://example.com/v2/mcp",
            "headers": {"X-Tenant": "new"},
            "credential": false,
            "by": by,
            "scope": "space",
        });
        let EventData::McpServerUpdated(updated) =
            EventKind::McpServerUpdated.decode(&http).unwrap()
        else {
            panic!("the data is an HTTP server update");
        };
        assert_eq!(updated.url.as_deref(), Some("https://example.com/v2/mcp"));
        assert_eq!(
            updated.headers.unwrap().get("X-Tenant").map(String::as_str),
            Some("new")
        );

        let stdio = serde_json::json!({
            "server": server,
            "command": "./bin/server",
            "args": ["--data", "${PLUGIN_DATA}/docs"],
            "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"},
            "cwd": "work",
            "data_cwd": true,
            "credential": false,
            "by": by,
            "scope": "space",
        });
        let EventData::McpServerUpdated(updated) =
            EventKind::McpServerUpdated.decode(&stdio).unwrap()
        else {
            panic!("the data is a stdio server update");
        };
        assert_eq!(updated.command.as_deref(), Some("./bin/server"));
        assert_eq!(updated.args, ["--data", "${PLUGIN_DATA}/docs"]);
        assert_eq!(updated.cwd.as_deref(), Some("work"));
        assert!(updated.data_cwd);

        let mut mixed = stdio;
        mixed["url"] = serde_json::json!("https://example.com/mcp");
        assert!(EventKind::McpServerUpdated.decode(&mixed).is_err());
        let mut bad_command = http;
        bad_command["command"] = serde_json::json!("../bin/server");
        assert!(EventKind::McpServerUpdated.decode(&bad_command).is_err());
    }
}
