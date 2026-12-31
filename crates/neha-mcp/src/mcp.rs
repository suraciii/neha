//! The Model Context Protocol client.
//!
//! The Space calls a Plugin's MCP server over the Streamable HTTP transport:
//! one JSON-RPC 2.0 message per POST, answered with a JSON document or an
//! event stream. This module owns the protocol the client speaks: tool
//! pagination, content and resource decoding, header policy, and Card security
//! policy. [`McpClient`] implements the HTTP exchange in a private child
//! module.
//!
//! A server the Space cannot reach, or whose answer does not fit the
//! protocol, becomes an [`McpError`] that the Space reports, and the
//! credential never enters an error message.

use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use serde_json::{Value, json};

mod http;
pub(super) mod oauth;
mod sessions;
pub use http::{McpClient, OpenDetails, ServerIcon, ServerInfo};
pub use sessions::{forget_session_scope, session_client};

/// The MCP protocol revision this client offers in its handshake.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// The MCP protocol revisions this client accepts from a server's handshake.
///
/// The client offers [`PROTOCOL_VERSION`]; a server may answer with an older
/// revision of the compatibility window or with a newer one it supports, and
/// every later request carries the negotiated revision in
/// `MCP-Protocol-Version`.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-03-26", "2025-06-18", "2025-11-25"];

/// The supported protocol revision one server's handshake named, when the
/// client speaks it.
pub(crate) fn supported_protocol_version(version: &str) -> Option<&'static str> {
    SUPPORTED_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|supported| *supported == version)
}

/// The client name the client states in its handshake.
pub(crate) const CLIENT_NAME: &str = "neha";

/// The refusal when a server's handshake names no protocol version.
pub(crate) const VERSION_MISSING: &str = "the MCP server's handshake named no protocol version";

/// The refusal when a server speaks another protocol revision.
pub(crate) const VERSION_MISMATCH: &str =
    "the MCP server speaks a protocol version this Space does not";

/// The `initialize` parameters the client sends.
///
/// The client name and the app-rendering extension never change; `version` is
/// the client's own handshake version.
pub(crate) fn initialize_params(version: &str) -> Value {
    let mut extensions = serde_json::Map::new();
    extensions.insert(
        UI_EXTENSION.to_owned(),
        json!({"mimeTypes": [APP_MIME_TYPE]}),
    );
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {"extensions": extensions},
        "clientInfo": {"name": CLIENT_NAME, "version": version},
    })
}

/// The fixed refusal and migration guidance for a stdio MCP server.
///
/// Space no longer launches stdio MCP servers. The same sentence is reported
/// when a package declares one, when a historical stdio server is listed,
/// discovered, or called, and when its installation is refused. The text names
/// the three supported paths and stays stable because a client shows it;
/// nothing is interpolated into it.
pub const STDIO_REFUSAL: &str = "this Space no longer supports stdio MCP servers: connect a cloud service \
     with a remote HTTP or OAuth MCP server, use Skill scripts for a stateless short script, or \
     use Computer MCP for a long-running local tool";

/// The MCP extension that lets a tool answer with an interactive Card.
pub const UI_EXTENSION: &str = "io.modelcontextprotocol/ui";

/// The media type an MCP App's HTML carries.
pub const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";

/// The policy a client applies when an app's resource declares none.
///
/// It admits no network: the app runs its own code and inline styles, and may
/// create local blob workers, local image and media previews, and data fonts.
pub const DEFAULT_APP_CSP: &str = "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; base-uri 'self'; object-src 'none'; worker-src blob:";

/// The longest `ui://` resource URI this client accepts from one declaration.
pub const MAX_UI_RESOURCE_URI: usize = 2048;

/// How a configured header name is treated.
///
/// A package's headers are visible data, not a credential. Two names the Space
/// decides for itself are told apart so a caller can report one policy apart
/// from the other: a header that could carry a credential keeps a server out of
/// the record, and a header the client owns is dropped from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderClass {
    /// A header whose name conventionally carries a secret. The Space never
    /// sends one a package configures, and never stores it.
    Credential,
    /// A header the client owns for the protocol, the request's framing, or a
    /// proxy. A configured value never replaces or duplicates it.
    Generated,
}

/// Classifies a configured header name under the policy the Space applies.
///
/// The comparison ignores case, as header names do. [`HeaderClass::Credential`]
/// wins when a name matches both rules, so `Proxy-Authorization` is refused
/// rather than sent. `None` means a header the Space neither supplies nor
/// treats as a secret: a package's own data, sent as configured.
#[must_use]
pub fn header_class(name: &str) -> Option<HeaderClass> {
    let name = name.trim().to_ascii_lowercase();
    // A name that merely contains one of these words is treated as a
    // credential: a header convention is not something a package's data can
    // prove, and refusing one visible header costs only a server's entry.
    if matches!(
        name.as_str(),
        "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
    ) || ["auth", "token", "key", "secret", "password", "credential"]
        .iter()
        .any(|part| name.contains(part))
    {
        return Some(HeaderClass::Credential);
    }
    if name.starts_with("proxy-")
        || matches!(
            name.as_str(),
            "accept"
                | "content-type"
                | "mcp-session-id"
                | "mcp-protocol-version"
                | "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "accept-encoding"
                | "user-agent"
        )
    {
        return Some(HeaderClass::Generated);
    }
    None
}

/// The largest answer this client reads for one request.
pub const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

/// The most pages one tool listing may follow.
///
/// A server that keeps naming fresh cursors would otherwise spend the run's
/// whole budget before the Model sees a single tool.
pub(crate) const MAX_TOOL_PAGES: usize = 32;

/// The most tools this client accepts from one server.
///
/// Large enterprise MCP gateways may expose hundreds of tools; exceeding this
/// cap keeps the first `MAX_TOOLS` tools cleanly with a truncation marker
/// instead of failing the whole server.
pub(crate) const MAX_TOOLS: usize = 512;

/// A tool one server offers.
///
/// A declaration names who may see the tool and whether calling it may change
/// data. A tool that names no visibility is offered to both the Model and an
/// app; one that names `["model"]` or `["app"]` is offered only to that reader,
/// and one that names neither is not offered at all.
#[derive(Clone, Debug, PartialEq)]
pub struct McpTool {
    /// The tool's original name.
    pub name: String,
    /// What the tool does; empty when the server declares none.
    pub description: String,
    /// The tool's JSON input schema; empty when the server declares none.
    pub input_schema: Value,
    /// The `ui://` resource that renders this tool's answer, when it names one.
    pub ui_resource: Option<String>,
    /// Whether the Model is offered this tool.
    pub model_visible: bool,
    /// Whether an app may call this tool.
    pub app_visible: bool,
    /// Whether the server marks a call as changing data.
    ///
    /// The hint is the server's promise, not the Space's: a destructive call
    /// an app makes waits for the reader to confirm it.
    pub destructive_hint: bool,
    /// Whether the server declares the tool changes nothing.
    ///
    /// `Some(true)` and `Some(false)` are the server's declarations, while
    /// `None` is a server that declared nothing. The approval gate reads the
    /// declaration beside the tool's name, so a read-only claim never stands
    /// alone.
    pub read_only_hint: Option<bool>,
}

/// The tools a server declares across all pages of one listing.
///
/// The listing follows `tools/list` pagination: a declaration counts even when
/// the tool is not public, the last page may end exactly at the page limit,
/// and a repeated cursor is refused. Only the RPC belongs to the client; this
/// owns the listing's state and limits.
#[derive(Default)]
pub(crate) struct ToolPages {
    tools: Vec<McpTool>,
    declared: usize,
    cursor: Option<String>,
    seen: HashSet<String>,
    pages: usize,
    truncated: bool,
}

impl ToolPages {
    /// Starts a listing with its first request.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The parameters for the next page request.
    pub(crate) fn params(&self) -> Value {
        match &self.cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        }
    }

    /// Accepts one page and returns whether another page follows.
    ///
    /// When a server lists more than [`MAX_TOOLS`] tools or more than
    /// [`MAX_TOOL_PAGES`] pages, the listing stops cleanly with the tools read
    /// so far and sets [`Self::truncated`] instead of failing the server.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the page does not fit the protocol
    /// or repeats a cursor.
    pub(crate) fn accept(&mut self, result: &Value) -> Result<bool, McpError> {
        self.pages = self.pages.saturating_add(1);
        let page = result.as_object().ok_or_else(malformed)?;
        let listed = page
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(malformed)?;
        for tool in listed {
            if self.declared >= MAX_TOOLS {
                self.truncated = true;
                return Ok(false);
            }
            self.declared = self.declared.saturating_add(1);
            if let Some(tool) = tool_from_json(tool)? {
                self.tools.push(tool);
            }
        }
        let next = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_owned);
        let Some(next) = next else {
            return Ok(false);
        };
        // A server that repeats a cursor would page forever — always report as a
        // protocol error, even on the final allowed page.
        if !self.seen.insert(next.clone()) {
            return Err(protocol_error("the MCP server repeated a page cursor"));
        }
        if self.pages >= MAX_TOOL_PAGES {
            self.truncated = true;
            return Ok(false);
        }
        self.cursor = Some(next);
        Ok(true)
    }

    /// The tools every accepted page made public, plus whether listing stopped
    /// early at [`MAX_TOOLS`] or [`MAX_TOOL_PAGES`].
    pub(crate) fn into_parts(self) -> (Vec<McpTool>, bool) {
        (self.tools, self.truncated)
    }
}

/// One content block of a tool result.
#[derive(Clone, Debug, PartialEq)]
pub enum McpContent {
    /// Text the Model reads as text.
    Text(String),
    /// An image the Space keeps as a File.
    Image {
        /// The image's media type.
        media_type: String,
        /// The image's bytes, decoded from the server's base64.
        data: Vec<u8>,
    },
    /// An audio clip the Model reads as JSON text.
    ///
    /// The wire carries the clip's bytes as standard base64, so a credential
    /// they hide is invisible to the literal redaction: the decoded bytes are
    /// searched instead.
    Audio {
        /// The clip's bytes as standard base64, as the server sent them.
        data: String,
        /// The clip's media type, when the server declares one.
        mime_type: Option<String>,
        /// The whole content block, as the server sent it.
        ///
        /// The Model reads the server's own JSON block, so fields this client
        /// does not parse (annotations, `_meta`, a future addition) survive.
        raw: Value,
    },
    /// An embedded resource, as the server sent it.
    Resource {
        /// The resource's URI.
        uri: String,
        /// The resource's media type, when the server declares one.
        mime_type: Option<String>,
        /// The resource's text, when it carries text.
        text: Option<String>,
        /// The resource's bytes as standard base64, when it carries a blob.
        blob: Option<String>,
        /// The whole content block, as the server sent it.
        ///
        /// The Model reads the server's own JSON block, so fields this client
        /// does not parse (annotations, `_meta`, a future addition) survive.
        raw: Value,
    },
    /// A block this client does not model, as the server sent it.
    Other(Value),
}

impl McpContent {
    /// Whether this block hides a secret in opaque bytes or base64 payloads
    /// that text redaction would not clean safely.
    ///
    /// Covers every variant: `Text` (base64 payloads), `Image` (`media_type`
    /// and decoded bytes), `Audio` (`mime_type`, base64 `data`, and `raw`
    /// including `_meta`/`annotations`), `Resource` (`uri`, `mime_type`,
    /// `text`, `blob`, and `raw` including `_meta`/`annotations`), and `Other`
    /// (every string/key in the JSON value). Plain text occurrences in `Text`,
    /// `Resource.text`, and JSON fields are handled by
    /// [`crate::redact::SecretSet::scrub_text`] and
    /// [`crate::redact::SecretSet::scrub_json`].
    pub fn carries_credential(&self, secrets: &crate::redact::SecretSet) -> bool {
        if secrets.is_empty() {
            return false;
        }
        match self {
            Self::Text(text) => secrets.contains_in_base64(text),
            Self::Image { media_type, data } => {
                secrets.contains_in_text(media_type)
                    || secrets.contains_in_base64(media_type)
                    || secrets.contains_in_bytes(data)
            }
            Self::Audio {
                data,
                mime_type,
                raw,
            } => {
                mime_type.as_deref().is_some_and(|mime_type| {
                    secrets.contains_in_text(mime_type) || secrets.contains_in_base64(mime_type)
                }) || secrets.contains_in_wire_base64(data)
                    || secrets.contains_in_json_base64(raw)
            }
            Self::Resource {
                uri,
                mime_type,
                text,
                blob,
                raw,
            } => {
                secrets.contains_in_base64(uri)
                    || mime_type.as_deref().is_some_and(|mime_type| {
                        secrets.contains_in_text(mime_type) || secrets.contains_in_base64(mime_type)
                    })
                    || text
                        .as_deref()
                        .is_some_and(|text| secrets.contains_in_base64(text))
                    || blob
                        .as_deref()
                        .is_some_and(|blob| secrets.contains_in_wire_base64(blob))
                    || secrets.contains_in_json_base64(raw)
            }
            Self::Other(value) => secrets.contains_in_json_base64(value),
        }
    }
}

/// What one tool call answered.
#[derive(Clone, Debug, PartialEq)]
pub struct McpAnswer {
    /// The answer's content blocks, in the order the server sent them.
    pub content: Vec<McpContent>,
    /// Whether the server reported the call as failed.
    pub is_error: bool,
    /// The answer's `result` object, as the server sent it.
    pub raw: Value,
}

/// One resource an MCP server answered.
#[derive(Clone, Debug, PartialEq)]
pub struct McpResource {
    /// The resource's URI, as the server answered it.
    pub uri: String,
    /// The resource's media type, when the server declares one.
    pub mime_type: Option<String>,
    /// The resource's bytes: its text, or its decoded base64 blob.
    pub data: Vec<u8>,
    /// The sandbox permissions the resource declares, under the names a Card
    /// records.
    ///
    /// Only permissions this build knows are kept, and each is mapped from the
    /// MCP Apps name to the one the record holds.
    permissions: Vec<String>,
    /// The domains the resource's `_meta.ui.csp` declares, when it does.
    csp: Option<UiCsp>,
}

impl McpResource {
    /// The sandbox permissions the resource declares, under Card names.
    ///
    /// The MCP Apps extension names a permission the way a server declares it;
    /// the record holds the name the client understands. A permission this
    /// build does not know is dropped, so a server can only ask for a grant a
    /// Card can carry.
    #[must_use]
    pub fn permissions(&self) -> Vec<String> {
        self.permissions.clone()
    }

    /// The Content Security Policy a client applies to the app this resource
    /// holds.
    ///
    /// A resource that declares no policy gets the restrictive default. A
    /// policy names only the origins this Space accepts: the declared domains
    /// widen the directives the MCP Apps extension assigns them, and every
    /// directive it does not assign stays locked down. The app keeps the same
    /// local capabilities under either policy: `blob:` workers, `blob:` image
    /// and media previews, and `data:` fonts; `worker-src` admits only `blob:`
    /// and never a declared origin.
    ///
    /// A declared source that names the credential, or whose origin would, is
    /// dropped: the policy is stored in the record, and a credential never is.
    /// The policy is built under the bound a Card accepts, so a declaration
    /// too large for a Card falls back to the restrictive default instead of
    /// becoming unrecordable. The collection stops as soon as the declaration
    /// is already past that bound, so a server cannot make the Space serialize
    /// a policy it will refuse.
    #[must_use]
    pub fn content_security_policy(&self, credential: Option<&str>) -> String {
        let secrets = credential.map_or_else(
            crate::redact::SecretSet::empty,
            crate::redact::SecretSet::single,
        );
        self.content_security_policy_for(&secrets)
    }

    /// The Content Security Policy a client applies to the app this resource
    /// holds, dropping any declared origin that carries any secret in `secrets`.
    #[must_use]
    pub fn content_security_policy_for(&self, secrets: &crate::redact::SecretSet) -> String {
        let Some(csp) = &self.csp else {
            return DEFAULT_APP_CSP.to_owned();
        };
        // A resource domain is named by five directives; every other domain
        // is named by one. Frame sources are also capped at the sandbox
        // proxy's own bound, so a Card policy always fits the response header
        // the proxy rebuilds from it.
        let mut budget = CspBudget::default();
        let Some(resources) = csp_origins(
            &csp.resource_domains,
            secrets,
            5,
            MAX_CSP_ORIGINS,
            &mut budget,
        ) else {
            return DEFAULT_APP_CSP.to_owned();
        };
        let Some(connect) = csp_origins(
            &csp.connect_domains,
            secrets,
            1,
            MAX_CSP_ORIGINS,
            &mut budget,
        ) else {
            return DEFAULT_APP_CSP.to_owned();
        };
        let Some(frames) = csp_origins(
            &csp.frame_domains,
            secrets,
            1,
            MAX_FRAME_SOURCES,
            &mut budget,
        ) else {
            return DEFAULT_APP_CSP.to_owned();
        };
        let Some(base) = csp_origins(
            &csp.base_uri_domains,
            secrets,
            1,
            MAX_CSP_ORIGINS,
            &mut budget,
        ) else {
            return DEFAULT_APP_CSP.to_owned();
        };
        let directives = [
            "default-src 'none'".to_owned(),
            with_sources("script-src 'self' 'unsafe-inline'", &resources),
            with_sources("style-src 'self' 'unsafe-inline'", &resources),
            with_sources("img-src 'self' data: blob:", &resources),
            with_sources("media-src 'self' data: blob:", &resources),
            with_sources("font-src 'self' data:", &resources),
            if connect.is_empty() {
                "connect-src 'none'".to_owned()
            } else {
                with_sources("connect-src", &connect)
            },
            if frames.is_empty() {
                "frame-src 'none'".to_owned()
            } else {
                with_sources("frame-src", &frames)
            },
            if base.is_empty() {
                "base-uri 'self'".to_owned()
            } else {
                with_sources("base-uri", &base)
            },
            "object-src 'none'".to_owned(),
            // A blob worker inherits the app's own policy and shares its opaque
            // origin; it is never widened by a declared resource origin.
            "worker-src blob:".to_owned(),
        ];
        let mut policy = String::new();
        for directive in directives {
            // The bound is enforced as the policy is built: a declared policy
            // that would outgrow a Card never becomes one.
            if !append_directive(&mut policy, &directive) {
                return DEFAULT_APP_CSP.to_owned();
            }
        }

        policy
    }
}

/// The Content Security Policy domains one resource declares.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct UiCsp {
    /// Origins the app may connect to.
    connect_domains: Vec<String>,
    /// Origins the app may load scripts, styles, images, fonts, and media from.
    resource_domains: Vec<String>,
    /// Origins the app may frame.
    frame_domains: Vec<String>,
    /// Origins the app's documents may use as their base.
    base_uri_domains: Vec<String>,
}

/// An MCP call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpError {
    /// The server could not be reached, or did not answer in time.
    Unreachable(String),
    /// The server refused the Space's credential.
    NotConnected {
        /// The HTTP status the server answered.
        status: u16,
    },
    /// The server asked the client to back off (HTTP 429).
    RateLimited {
        /// Parsed numeric `Retry-After` delay in seconds, when provided.
        retry_after_secs: Option<u64>,
        /// Fixed safe message (never carries URL, headers, or credentials).
        message: String,
    },
    /// The server answered with a 5xx HTTP status.
    UpstreamUnavailable {
        /// The HTTP 5xx status the server answered.
        status: u16,
        /// Parsed numeric `Retry-After` delay in seconds on HTTP 503, when provided.
        retry_after_secs: Option<u64>,
        /// Fixed safe message (never carries URL, headers, or credentials).
        message: String,
    },
    /// The server's answer did not fit the protocol.
    Protocol(String),
}

impl std::fmt::Display for McpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(message)
            | Self::Protocol(message)
            | Self::RateLimited { message, .. }
            | Self::UpstreamUnavailable { message, .. } => formatter.write_str(message),
            Self::NotConnected { status } => {
                write!(formatter, "the MCP server is not connected (HTTP {status})")
            }
        }
    }
}

impl std::error::Error for McpError {}

/// One tool as the server declared it.
///
/// A declaration that names no visibility is offered to the Model and to an
/// app, one that names only `"model"` or `"app"` is offered to that reader
/// alone, and one that names neither is refused. A tool that names a `ui://`
/// resource carries it so a call can show its answer as a Card, and a
/// `destructiveHint` annotation marks a call an app must confirm.
pub(crate) fn tool_from_json(value: &Value) -> Result<Option<McpTool>, McpError> {
    let object = value.as_object().ok_or_else(malformed)?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(malformed)?;
    let description = object
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let input_schema = object
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let meta = object.get("_meta").and_then(Value::as_object);
    let ui = meta
        .and_then(|meta| meta.get("ui"))
        .and_then(Value::as_object);
    // A declaration that names no visibility is offered to both readers; an
    // array keeps only the two names this build knows, and one that keeps
    // neither is refused rather than offered to a reader the server did not
    // name.
    let (model_visible, app_visible) = match ui.and_then(|ui| ui.get("visibility")) {
        None => (true, true),
        Some(Value::Array(visibility)) => {
            let model = visibility
                .iter()
                .any(|entry| entry.as_str() == Some("model"));
            let app = visibility.iter().any(|entry| entry.as_str() == Some("app"));
            if !model && !app {
                return Ok(None);
            }
            (model, app)
        }
        // A visibility of another shape names no reader this build can trust:
        // the tool is refused rather than offered to both.
        Some(_) => return Ok(None),
    };
    // `annotations` is a field of the tool object itself, not of `_meta`; only
    // literal JSON booleans count, and any other shape leaves the hint unset.
    let annotations = neha::mcp::ToolAnnotations::from_tool_value(value);
    let destructive_hint = annotations.destructive_hint;
    let read_only_hint = annotations.read_only_hint;
    // The nested form is the current one; the flat key is the deprecated form
    // an older server still writes.
    let resource = ui
        .and_then(|ui| ui.get("resourceUri"))
        .and_then(Value::as_str)
        .or_else(|| {
            meta.and_then(|meta| meta.get("ui/resourceUri"))
                .and_then(Value::as_str)
        });

    Ok(Some(McpTool {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema,
        ui_resource: resource.and_then(ui_resource),
        model_visible,
        app_visible,
        destructive_hint,
        read_only_hint,
    }))
}

/// The `ui://` resource a tool declaration names.
///
/// A resource of another scheme is no UI resource this client reads, and a
/// server that names one keeps a tool the model sees without a Card.
fn ui_resource(uri: &str) -> Option<String> {
    let uri = uri.trim();
    (!uri.is_empty() && uri.len() <= MAX_UI_RESOURCE_URI && uri.starts_with("ui://"))
        .then(|| uri.to_owned())
}

/// One content block of a tool result.
fn content_from_json(value: &Value) -> Result<McpContent, McpError> {
    let block = value.as_object().ok_or_else(malformed)?;
    match block.get("type").and_then(Value::as_str) {
        Some("text") => {
            let text = block
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?;
            Ok(McpContent::Text(text.to_owned()))
        }
        Some("image") => {
            let media_type = block
                .get("mimeType")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?;
            let data = block
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?;
            let data = decode_base64(data)
                .ok_or_else(|| protocol_error("the MCP server's image is not base64"))?;
            Ok(McpContent::Image {
                media_type: media_type.to_owned(),
                data,
            })
        }
        Some("audio") => {
            let data = block
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?;
            // The wire carries standard base64. A payload this client cannot
            // decode is refused here, like an image's, so the bytes the
            // credential check searches are exactly the bytes a record would
            // expose.
            decode_base64(data)
                .ok_or_else(|| protocol_error("the MCP server's audio is not base64"))?;
            let mime_type = match block.get("mimeType") {
                None => None,
                Some(Value::String(mime_type)) => Some(mime_type.clone()),
                Some(_) => return Err(malformed()),
            };
            Ok(McpContent::Audio {
                data: data.to_owned(),
                mime_type,
                raw: value.clone(),
            })
        }
        Some("resource") => {
            let resource = block
                .get("resource")
                .and_then(Value::as_object)
                .ok_or_else(malformed)?;
            let uri = resource
                .get("uri")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?;
            let mime_type = match resource.get("mimeType") {
                None => None,
                Some(Value::String(mime_type)) => Some(mime_type.clone()),
                Some(_) => return Err(malformed()),
            };
            let text = match resource.get("text") {
                None => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => return Err(malformed()),
            };
            let blob = match resource.get("blob") {
                None => None,
                Some(Value::String(blob)) => Some(blob.clone()),
                Some(_) => return Err(malformed()),
            };
            // A blob's size is bounded after decoding, so its base64 padding
            // cannot buy a server more than the answer limit.
            if let Some(blob) = &blob {
                let decoded = decode_base64(blob)
                    .ok_or_else(|| protocol_error("the MCP server's resource is not base64"))?;
                if decoded.len() > MAX_ANSWER_BYTES {
                    return Err(protocol_error("the server's answer is too large"));
                }
            }
            if text.is_some() == blob.is_some() {
                return Err(malformed());
            }
            Ok(McpContent::Resource {
                uri: uri.to_owned(),
                mime_type,
                text,
                blob,
                raw: value.clone(),
            })
        }
        _ => Ok(McpContent::Other(value.clone())),
    }
}

/// One tool result, as the server sent it.
pub(crate) fn answer_from_json(result: &Value) -> Result<McpAnswer, McpError> {
    let object = result.as_object().ok_or_else(malformed)?;
    let content = object
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(malformed)?
        .iter()
        .map(content_from_json)
        .collect::<Result<Vec<_>, _>>()?;
    let is_error = match object.get("isError") {
        None => false,
        Some(Value::Bool(is_error)) => *is_error,
        Some(_) => return Err(malformed()),
    };

    Ok(McpAnswer {
        content,
        is_error,
        raw: result.clone(),
    })
}

/// One resource answer, as the server sent it.
///
/// The answer's `contents` may hold more than one resource; only the entries
/// that name the requested URI count, and exactly one must.
pub(crate) fn resource_from_answer(uri: &str, result: &Value) -> Result<McpResource, McpError> {
    let object = result.as_object().ok_or_else(malformed)?;
    let contents = object
        .get("contents")
        .and_then(Value::as_array)
        .ok_or_else(malformed)?;
    let mut found = None;
    for content in contents {
        let content = content.as_object().ok_or_else(malformed)?;
        if content.get("uri").and_then(Value::as_str) != Some(uri) {
            continue;
        }
        if found.is_some() {
            return Err(protocol_error(
                "the MCP server answered one resource more than once",
            ));
        }
        found = Some(content);
    }
    let content = found
        .ok_or_else(|| protocol_error("the MCP server answered no resource it was asked for"))?;
    resource_from_json(uri, content)
}

/// One content entry of a `resources/read` answer.
fn resource_from_json(
    uri: &str,
    content: &serde_json::Map<String, Value>,
) -> Result<McpResource, McpError> {
    let mime_type = match content.get("mimeType") {
        None => None,
        Some(Value::String(mime_type)) => Some(mime_type.clone()),
        Some(_) => return Err(malformed()),
    };
    let text = match content.get("text") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(malformed()),
    };
    let blob = match content.get("blob") {
        None => None,
        Some(Value::String(blob)) => Some(blob.clone()),
        Some(_) => return Err(malformed()),
    };
    let data = match (text, blob) {
        (Some(text), None) => text.into_bytes(),
        (None, Some(blob)) => decode_base64(&blob)
            .ok_or_else(|| protocol_error("the MCP server's resource is not base64"))?,
        _ => return Err(malformed()),
    };
    if data.len() > MAX_ANSWER_BYTES {
        return Err(protocol_error("the server's answer is too large"));
    }

    Ok(McpResource {
        uri: uri.to_owned(),
        mime_type,
        data,
        permissions: ui_permissions(content.get("_meta")),
        csp: ui_csp(content.get("_meta")),
    })
}

/// Decodes standard-alphabet base64, with or without the final padding.
fn decode_base64(data: &str) -> Option<Vec<u8>> {
    STANDARD_NO_PAD.decode(data.trim_end_matches('=')).ok()
}

/// The Content Security Policy domains a resource's `_meta` declares.
///
/// A metadata document of another shape is no declaration: the resource gets
/// the restrictive default rather than a guessed policy.
fn ui_csp(meta: Option<&Value>) -> Option<UiCsp> {
    let csp = meta?
        .as_object()?
        .get("ui")?
        .as_object()?
        .get("csp")?
        .as_object()?;
    Some(UiCsp {
        connect_domains: declared_domains(csp.get("connectDomains")),
        resource_domains: declared_domains(csp.get("resourceDomains")),
        frame_domains: declared_domains(csp.get("frameDomains")),
        base_uri_domains: declared_domains(csp.get("baseUriDomains")),
    })
}

/// The sandbox permissions a resource's `_meta` declares, under Card names.
///
/// A declaration of another shape is no declaration. The MCP Apps extension
/// names a permission `clipboardWrite`; the record holds `clipboard-write`.
/// Only that one name is known here, and anything else is dropped before the
/// permission can reach a Card. The object form is the extension's; the array
/// form is accepted too, so a server that lists names is read the same way.
fn ui_permissions(meta: Option<&Value>) -> Vec<String> {
    let Some(ui) = meta
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("ui"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let granted = match ui.get("permissions") {
        // The extension declares a permission as an object. A false or null
        // value grants nothing, and a name the build does not know is dropped.
        Some(Value::Object(fields)) => matches!(
            fields.get("clipboardWrite"),
            Some(Value::Object(_) | Value::Bool(true))
        ),
        // The array form names the permissions a server wants.
        Some(Value::Array(entries)) => entries
            .iter()
            .any(|entry| entry.as_str() == Some("clipboardWrite")),
        _ => false,
    };
    if granted {
        return vec![neha::record::APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned()];
    }

    Vec::new()
}

/// The domains one policy field declares.
fn declared_domains(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The most unique origins one policy collects before it falls back.
///
/// The fixed directives already spend a few hundred bytes of the policy
/// budget, and a resource origin is named by five of them, so a declaration
/// keeping more origins than this is not worth building: it falls back from
/// the collection instead of spending work on source lists that are then
/// thrown away.
const MAX_CSP_ORIGINS: usize = 64;

/// The bounds a policy's declared sources are collected under.
///
/// Every accepted origin is counted and its serialized text estimated as an
/// upper bound: one space follows it in each directive that names it. A
/// declaration past either bound falls back, so it is refused while it is still
/// being read and no directive is built.
#[derive(Default)]
struct CspBudget {
    /// The unique origins kept across every directive.
    origins: usize,
    /// An upper bound on the bytes those origins serialize into.
    bytes: usize,
}

impl CspBudget {
    /// Adds one kept origin that `copies` directives will name.
    ///
    /// Returns false once the collected sources already doom the policy: too
    /// many origins to build a small policy, or source text past the Card's
    /// whole policy budget. The byte estimate over-counts rather than
    /// under-counts, so the authoritative bound is still checked when the
    /// directives are appended.
    fn add(&mut self, origin: &str, copies: usize) -> bool {
        self.origins += 1;
        self.bytes = self
            .bytes
            .saturating_add(origin.len().saturating_add(1).saturating_mul(copies));
        self.origins <= MAX_CSP_ORIGINS && self.bytes <= neha::record::MAX_CARD_CSP_BYTES
    }
}

/// The declared sources this Space accepts, as origins, in order, once each.
///
/// A source is checked against the credential because the policy is stored in
/// the record; a duplicate is skipped in constant time. Each kept origin is
/// counted into `budget` before it is kept, and `None` means the declaration
/// outgrew the budget or its directive's `max_origins` count: the caller falls
/// back without building a directive.
fn csp_origins(
    declared: &[String],
    secrets: &crate::redact::SecretSet,
    copies: usize,
    max_origins: usize,
    budget: &mut CspBudget,
) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    let mut origins = Vec::new();
    for source in declared {
        if let Some(origin) = csp_origin(source, secrets)
            && seen.insert(origin.clone())
        {
            if !budget.add(&origin, copies) || origins.len() >= max_origins {
                return None;
            }
            origins.push(origin);
        }
    }
    Some(origins)
}

/// Appends one directive to a policy, if the policy still fits a Card.
fn append_directive(policy: &mut String, directive: &str) -> bool {
    let separator = if policy.is_empty() { 0 } else { 2 };
    if policy
        .len()
        .saturating_add(separator)
        .saturating_add(directive.len())
        > neha::record::MAX_CARD_CSP_BYTES
    {
        return false;
    }
    if !policy.is_empty() {
        policy.push_str("; ");
    }
    policy.push_str(directive);

    true
}

/// Appends origins to a directive, when there is one to append.
fn with_sources(directive: &str, sources: &[String]) -> String {
    if sources.is_empty() {
        directive.to_owned()
    } else {
        format!("{directive} {}", sources.join(" "))
    }
}

/// Returns one declared source as an origin this Space accepts.
///
/// A source must be exactly an origin: `https://` anywhere, or `http://` on
/// the Space's own machine (`127.0.0.1` or `localhost`), a host of lowercase
/// ASCII letters, digits, dots, and hyphens, and an optional numeric port. A
/// path, a query, a fragment, a credential, userinfo, whitespace, a separator,
/// a wildcard, or another scheme is no origin: dropping it can only narrow the
/// policy, never widen it. An origin whose text names the credential is
/// dropped too, because the policy is stored in the record.
fn csp_origin(source: &str, secrets: &crate::redact::SecretSet) -> Option<String> {
    let source = source.trim();
    if source.is_empty()
        || source.len() > 255
        || secrets.contains_in_text(source)
        || secrets.contains_in_base64(source)
    {
        return None;
    }
    let (scheme, authority) = source.split_once("://")?;
    if !matches!(scheme, "https" | "http") {
        return None;
    }
    // Only what an origin's authority may carry: letters and digits, a dot, a
    // hyphen, and the colon before a port. Anything else (a path, a query, a
    // fragment, userinfo, a separator, a quote, a wildcard, whitespace) is no
    // source this policy stores.
    if !authority.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b':')
    }) {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => {
            if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            port.parse::<u16>().ok()?;
            (host, Some(port))
        }
        None => (authority, None),
    };
    if host.is_empty()
        || host.len() > 253
        || !host.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
    {
        return None;
    }
    if scheme == "http" && !is_loopback_host(host) {
        return None;
    }
    let mut origin = format!("{scheme}://{host}");
    if let Some(port) = port {
        origin.push(':');
        origin.push_str(port);
    }
    // The host is lowercase already, but a port can also spell a secret.
    if secrets.contains_in_text(&origin) || secrets.contains_in_base64(&origin) {
        return None;
    }

    Some(origin)
}

/// Whether a host is the Space's own machine, by the name a policy uses.
///
/// Only the two names the proxy's inherited policy can express are accepted:
/// `127.0.0.1` and `localhost`. Every address in 127.0.0.0/8 is loopback too,
/// but a policy cannot name one, so accepting it would store a declaration the
/// proxy could never make effective.
fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1")
}

/// The most frame sources one Card policy may declare or the sandbox proxy
/// names in its response header.
///
/// This is the proxy's own bound, so a policy this route is handed cannot turn
/// one page's header into an unbounded source list. A declared policy with
/// more frame domains than this falls back to the restrictive default instead
/// of building a `frame-src` the proxy would refuse.
pub const MAX_FRAME_SOURCES: usize = 32;

/// The frame sources one Card policy admits to the sandbox proxy.
///
/// The proxy's response header carries a `frame-src` directive built from the
/// Card's policy, which reaches the route as a query parameter, so it is
/// untrusted: the page embedding the proxy chooses it. Only the `frame-src`
/// directive is read; every other directive is ignored. Every source must be
/// exactly an origin this Space accepts (see `csp_origin`), and the policy's
/// directive boundaries are the semicolons the Space's own policy format
/// separates with, so a source carrying one is malformed rather than a
/// directive boundary to trust. A policy that names no frame source, names a
/// source that is no origin, or outgrows the bounds falls back to no source
/// rather than to a directive built from text this Space cannot vouch for; a
/// fallback only ever narrows where the app's frame may navigate.
pub fn sandbox_frame_sources(policy: Option<&str>) -> Vec<String> {
    let Some(policy) = policy else {
        return Vec::new();
    };
    if policy.len() > neha::record::MAX_CARD_CSP_BYTES {
        return Vec::new();
    }
    let tokens: Vec<&str> = policy.split_whitespace().collect();
    let Some(start) = tokens
        .iter()
        .position(|token| token.eq_ignore_ascii_case("frame-src"))
    else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    for token in &tokens[start + 1..] {
        let (source, ends_directive) = match token.strip_suffix(';') {
            Some(source) => (source, true),
            None => (*token, false),
        };
        // A semicolon inside a source is neither a source nor a boundary this
        // parser may trust: the policy format separates directives with `"; "`,
        // so such a token means the policy is malformed.
        if source.contains(';') {
            return Vec::new();
        }
        if !source.is_empty() {
            if sources.len() == MAX_FRAME_SOURCES {
                return Vec::new();
            }
            let Some(origin) = csp_origin(source, &crate::redact::SecretSet::empty()) else {
                return Vec::new();
            };
            sources.push(origin);
        }
        if ends_directive {
            break;
        }
    }

    sources
}

/// The failure every shape of malformed answer reports.
pub(crate) fn malformed() -> McpError {
    protocol_error("the MCP server's answer did not fit the protocol")
}

/// Builds a [`McpError::Protocol`].
fn protocol_error(message: &str) -> McpError {
    McpError::Protocol(message.to_owned())
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::{Value, json};

    use super::{
        APP_MIME_TYPE, DEFAULT_APP_CSP, HeaderClass, MAX_CSP_ORIGINS, MAX_FRAME_SOURCES,
        McpContent, McpResource, UiCsp, header_class,
    };

    #[test]
    fn a_header_name_is_classified_by_what_it_carries() {
        for name in [
            "Authorization",
            "proxy-authorization",
            "Cookie",
            "Set-Cookie",
            "X-Api-Key",
            "X-Auth-Token",
            "X-Secret",
            "X-Password",
            "X-Credential",
            "Tenant-Token",
        ] {
            assert_eq!(header_class(name), Some(HeaderClass::Credential), "{name}");
        }
        for name in [
            "Accept",
            "Content-Type",
            "Mcp-Session-Id",
            "MCP-Protocol-Version",
            "Host",
            "Content-Length",
            "Transfer-Encoding",
            "Connection",
            "Proxy-Connection",
            "Accept-Encoding",
            "User-Agent",
        ] {
            assert_eq!(header_class(name), Some(HeaderClass::Generated), "{name}");
        }
        for name in ["X-Tenant", "X-Trace-Id", ""] {
            assert_eq!(header_class(name), None, "{name}");
        }
        assert_eq!(
            header_class("proxy-authorization"),
            Some(HeaderClass::Credential),
            "a proxy credential is a credential before it is a proxy header"
        );
    }

    fn app_resource(csp: Option<UiCsp>) -> McpResource {
        McpResource {
            uri: "ui://charts/bar".to_owned(),
            mime_type: Some(APP_MIME_TYPE.to_owned()),
            data: b"<html></html>".to_vec(),
            permissions: Vec::new(),
            csp,
        }
    }

    #[test]
    fn an_apps_policy_names_only_declared_origins() {
        assert_eq!(
            app_resource(None).content_security_policy(None),
            DEFAULT_APP_CSP,
            "a resource that declares no policy gets the restrictive default"
        );

        let declared = UiCsp {
            connect_domains: vec![
                "https://api.example.com".to_owned(),
                "http://127.0.0.1:8080".to_owned(),
                "http://localhost:3000".to_owned(),
                "http://example.com".to_owned(),
                "ftp://files.example.com".to_owned(),
                "https://api.example.com/path".to_owned(),
                "https://user@api.example.com".to_owned(),
            ],
            resource_domains: vec![
                "https://cdn.example.com".to_owned(),
                "https://cdn.example.com".to_owned(),
                "https://cdn.example.com/path".to_owned(),
            ],
            frame_domains: vec!["https://frames.example.com".to_owned()],
            base_uri_domains: Vec::new(),
        };
        let policy = app_resource(Some(declared)).content_security_policy(None);

        assert!(policy.contains("default-src 'none'"), "{policy}");
        assert!(policy.contains("object-src 'none'"), "{policy}");
        assert!(
            policy.contains("script-src 'self' 'unsafe-inline' https://cdn.example.com;"),
            "{policy}"
        );
        assert!(
            policy.contains("style-src 'self' 'unsafe-inline' https://cdn.example.com;"),
            "{policy}"
        );
        assert!(
            policy.contains("img-src 'self' data: blob: https://cdn.example.com;"),
            "{policy}"
        );
        assert!(
            policy.contains("media-src 'self' data: blob: https://cdn.example.com;"),
            "{policy}"
        );
        assert!(
            policy.contains("font-src 'self' data: https://cdn.example.com;"),
            "{policy}"
        );
        assert!(
            policy.contains(
                "connect-src https://api.example.com http://127.0.0.1:8080 http://localhost:3000;"
            ),
            "a declared origin widens only its directive: {policy}"
        );
        assert!(
            policy.contains("frame-src https://frames.example.com;"),
            "{policy}"
        );
        assert!(policy.contains("base-uri 'self';"), "{policy}");
        assert!(
            policy.ends_with("; worker-src blob:"),
            "a declared origin never widens worker-src: {policy}"
        );
        assert!(!policy.contains("'unsafe-eval'"), "{policy}");
        for refused in [
            "http://example.com",
            "ftp://",
            "https://api.example.com/path",
            "https://user@",
            "https://cdn.example.com/path",
        ] {
            assert!(
                !policy.contains(refused),
                "{refused} is no origin this Space accepts: {policy}"
            );
        }
    }

    #[test]
    fn an_apps_policy_that_would_outgrow_a_card_is_restricted() {
        // A resource origin is named by five directives. Derive a bounded
        // number of unique origins that outgrow the Card's whole-policy bound
        // from that bound, with each origin large enough that the size bound
        // trips before the collection's origin count.
        let copies = 5;
        let origin = |index: usize| format!("https://{}{index}.example.com", "a".repeat(175));
        let per_origin = origin(0).len() + 1;
        let count = neha::record::MAX_CARD_CSP_BYTES / (per_origin * copies) + 1;
        assert!(
            count <= MAX_CSP_ORIGINS,
            "the size bound trips before the origin count"
        );
        let many: Vec<String> = (0..count).map(origin).collect();
        let declared = UiCsp {
            connect_domains: Vec::new(),
            resource_domains: many,
            frame_domains: Vec::new(),
            base_uri_domains: Vec::new(),
        };

        assert_eq!(
            app_resource(Some(declared)).content_security_policy(None),
            DEFAULT_APP_CSP,
            "a policy a Card cannot hold falls back instead of failing the record"
        );
    }

    #[test]
    fn the_default_app_policy_grants_only_local_capabilities() {
        assert_eq!(
            DEFAULT_APP_CSP.split("; ").collect::<Vec<_>>(),
            vec![
                "default-src 'none'",
                "script-src 'self' 'unsafe-inline'",
                "style-src 'self' 'unsafe-inline'",
                "img-src 'self' data: blob:",
                "media-src 'self' data: blob:",
                "font-src 'self' data:",
                "connect-src 'none'",
                "base-uri 'self'",
                "object-src 'none'",
                "worker-src blob:",
            ]
        );
        assert!(!DEFAULT_APP_CSP.contains("'unsafe-eval'"));
    }

    #[test]
    fn an_apps_policy_keeps_frame_sources_within_the_proxy_bound() {
        let frames = |count: usize| -> Vec<String> {
            (0..count)
                .map(|index| format!("https://frames{index}.example"))
                .collect()
        };
        let declared = UiCsp {
            frame_domains: frames(MAX_FRAME_SOURCES),
            ..UiCsp::default()
        };
        let policy = app_resource(Some(declared)).content_security_policy(None);
        assert!(
            policy.contains("frame-src https://frames0.example"),
            "{policy}"
        );
        assert_eq!(
            super::sandbox_frame_sources(Some(&policy)).len(),
            MAX_FRAME_SOURCES,
            "every declared frame source fits the proxy's bound"
        );

        // One more declared frame domain than the proxy can name falls back
        // to the restrictive default rather than producing a frame-src the
        // proxy would refuse.
        let declared = UiCsp {
            frame_domains: frames(MAX_FRAME_SOURCES + 1),
            ..UiCsp::default()
        };
        assert_eq!(
            app_resource(Some(declared)).content_security_policy(None),
            DEFAULT_APP_CSP
        );
    }

    #[test]
    fn an_apps_policy_keeps_blob_workers_frames_and_bases_local() {
        let declared = UiCsp {
            connect_domains: vec!["https://api.example.com".to_owned()],
            resource_domains: vec!["https://cdn.example.com".to_owned()],
            frame_domains: vec!["https://frames.example.com".to_owned()],
            base_uri_domains: vec!["https://base.example.com".to_owned()],
        };
        let policy = app_resource(Some(declared)).content_security_policy(None);
        let directive = |name: &str| {
            policy
                .split("; ")
                .find(|part| part.split_whitespace().next() == Some(name))
                .unwrap_or_else(|| panic!("missing {name} directive in {policy}"))
        };
        assert_eq!(
            directive("img-src"),
            "img-src 'self' data: blob: https://cdn.example.com"
        );
        assert_eq!(
            directive("media-src"),
            "media-src 'self' data: blob: https://cdn.example.com"
        );
        assert_eq!(
            directive("font-src"),
            "font-src 'self' data: https://cdn.example.com"
        );
        assert_eq!(directive("worker-src"), "worker-src blob:");
        assert_eq!(
            directive("frame-src"),
            "frame-src https://frames.example.com"
        );
        assert_eq!(directive("base-uri"), "base-uri https://base.example.com");
        assert_eq!(
            directive("connect-src"),
            "connect-src https://api.example.com"
        );
        // The local blob capability never widens a directive that could run
        // code, frame a document, or resolve a base URL.
        for name in [
            "script-src",
            "style-src",
            "font-src",
            "connect-src",
            "frame-src",
            "base-uri",
        ] {
            assert!(
                !directive(name).contains("blob:"),
                "{name} must not admit blob: {policy}"
            );
        }
        assert!(!policy.contains("'unsafe-eval'"), "{policy}");
    }

    #[test]
    fn an_apps_policy_takes_only_strict_origins() {
        for (source, expected) in [
            ("https://good.example", Some("https://good.example")),
            (
                "https://good.example:8443",
                Some("https://good.example:8443"),
            ),
            ("http://127.0.0.1:8123", Some("http://127.0.0.1:8123")),
            ("http://localhost", Some("http://localhost")),
        ] {
            assert_eq!(
                super::csp_origin(source, &crate::redact::SecretSet::empty()),
                expected.map(str::to_owned),
                "{source}"
            );
        }
        for source in [
            "https://a;script-src *",
            "https://x.example/\"",
            "https://x.example/<script>",
            "*",
            "https://*.example",
            "https://good.example/path",
            "https://good.example?query=1",
            "https://good.example#fragment",
            "https://user@good.example",
            "ftp://good.example",
            "HTTP://good.example",
            "https://Good.example",
            "http://good.example",
            // Only the loopback names the proxy's own policy can express are
            // origins this Space accepts: another 127.0.0.0/8 address or the
            // IPv6 loopback would be a declaration no policy could honor.
            "http://127.0.0.2:8123",
            "http://127.0.0.2",
            "http://127.1.2.3:8080",
            "http://[::1]:8123",
            "https://",
            "https://good.example:abc",
            "https://good.example:70000",
            "https://good.example:80/x",
        ] {
            assert_eq!(
                super::csp_origin(source, &crate::redact::SecretSet::empty()),
                None,
                "{source}"
            );
        }
        // A source whose text names the credential is no source, and neither
        // is one whose serialized origin does: the policy is stored.
        assert_eq!(
            super::csp_origin(
                "https://token-1.example",
                &crate::redact::SecretSet::single("token-1")
            ),
            None
        );
        assert_eq!(
            super::csp_origin(
                "https://good.example:8443",
                &crate::redact::SecretSet::single("8443")
            ),
            None
        );
    }

    #[test]
    fn an_apps_policy_drops_the_credential_from_a_declared_origin() {
        let declared = UiCsp {
            connect_domains: vec![
                "https://token-1.example".to_owned(),
                "https://good.example".to_owned(),
            ],
            ..UiCsp::default()
        };

        let policy = app_resource(Some(declared)).content_security_policy(Some("token-1"));

        assert!(
            policy.contains("connect-src https://good.example;"),
            "{policy}"
        );
        assert!(!policy.contains("token-1"), "{policy}");
        assert!(policy.len() <= neha::record::MAX_CARD_CSP_BYTES);
    }

    #[test]
    fn an_apps_policy_dedupes_and_keeps_its_bound_while_building() {
        // A source declared a thousand times is kept once and does not inflate
        // the policy.
        let declared = UiCsp {
            resource_domains: vec!["https://cdn.example.com".to_owned(); 1_000],
            ..UiCsp::default()
        };
        let policy = app_resource(Some(declared)).content_security_policy(None);
        assert_eq!(
            policy.matches("https://cdn.example.com").count(),
            5,
            "one per resource directive: {policy}"
        );
        assert!(policy.len() <= neha::record::MAX_CARD_CSP_BYTES);

        // Many declared domains would outgrow a Card: the restrictive default.
        let many: Vec<String> = (0..1_000)
            .map(|index| format!("https://cdn{index}.example.com"))
            .collect();
        let declared = UiCsp {
            resource_domains: many,
            ..UiCsp::default()
        };
        assert_eq!(
            app_resource(Some(declared)).content_security_policy(None),
            DEFAULT_APP_CSP,
            "a policy built past the Card bound falls back instead of failing"
        );
    }

    #[test]
    fn an_apps_policy_stops_collecting_a_declaration_that_cannot_fit() {
        // Thousands of declared domains are refused from the collection bound:
        // no directive string is built for a policy that cannot fit a Card.
        // The test completes without relying on the size of the declaration.
        let many: Vec<String> = (0..10_000)
            .map(|index| format!("https://cdn{index}.example.com"))
            .collect();
        let declared = UiCsp {
            connect_domains: many.clone(),
            resource_domains: many.clone(),
            frame_domains: many.clone(),
            base_uri_domains: many,
        };

        assert_eq!(
            app_resource(Some(declared)).content_security_policy(None),
            DEFAULT_APP_CSP,
            "a declaration past the collection bound falls back"
        );
    }

    #[test]
    fn an_apps_policy_counts_origins_while_it_collects_them() {
        // More unique origins than one policy may collect fall back even when
        // their text alone would fit: the count bound is checked while the
        // declaration is read, not after every directive is built.
        let many: Vec<String> = (0..MAX_CSP_ORIGINS + 1)
            .map(|index| format!("https://host{index}.example"))
            .collect();
        let declared = UiCsp {
            connect_domains: many,
            ..UiCsp::default()
        };

        assert_eq!(
            app_resource(Some(declared)).content_security_policy(None),
            DEFAULT_APP_CSP
        );
    }

    #[test]
    fn the_sandbox_proxy_names_only_a_cards_frame_sources() {
        // The proxy's header rebuilds the Card's frame-src and nothing else:
        // the policy itself is never re-emitted, so every other directive is
        // ignored rather than copied into a header.
        assert_eq!(
            super::sandbox_frame_sources(Some(
                "default-src 'none'; frame-src https://frames.example; object-src 'none'"
            )),
            ["https://frames.example".to_owned()]
        );
        assert_eq!(
            super::sandbox_frame_sources(Some("frame-src http://127.0.0.1:8080 http://localhost")),
            [
                "http://127.0.0.1:8080".to_owned(),
                "http://localhost".to_owned()
            ]
        );

        // A policy with no frame-src, or no frames, names no source: the
        // header falls back to 'none'.
        assert!(super::sandbox_frame_sources(None).is_empty());
        assert!(super::sandbox_frame_sources(Some("")).is_empty());
        assert!(super::sandbox_frame_sources(Some("frame-src 'none'")).is_empty());
        assert!(
            super::sandbox_frame_sources(Some("default-src 'none'; object-src 'none'")).is_empty()
        );
    }

    #[test]
    fn the_sandbox_proxy_refuses_a_frame_source_that_is_no_origin() {
        // A query parameter is untrusted text: only an origin this Space
        // accepts may become a source of the response's frame-src, so a
        // keyword, a wildcard, a path, userinfo, another scheme, a bare host,
        // or a non-loopback http origin falls back to naming no source.
        for policy in [
            "frame-src javascript:alert(1)",
            "frame-src *",
            "frame-src 127.0.0.2",
            "frame-src http://example.com",
            "frame-src https://frames.example/path",
            "frame-src https://user@frames.example",
            "frame-src https://UPPER.example",
            "frame-src https://",
            "frame-src https://a;b",
            "frame-src 'self'",
            "frame-src https://frames.example 'self'",
        ] {
            assert!(
                super::sandbox_frame_sources(Some(policy)).is_empty(),
                "{policy}"
            );
        }
        // One bad entry makes the whole source list unusable: a header built
        // from part of a list is not the policy the Card declared.
        assert!(
            super::sandbox_frame_sources(Some("frame-src https://frames.example *")).is_empty()
        );
    }

    #[test]
    fn the_sandbox_proxy_bounds_how_many_frame_sources_it_names() {
        let policy = |count: usize| {
            let sources: Vec<String> = (0..count)
                .map(|index| format!("https://frames{index}.example"))
                .collect();
            format!(
                "default-src 'none'; frame-src {}; object-src 'none'",
                sources.join(" ")
            )
        };

        assert_eq!(
            super::sandbox_frame_sources(Some(&policy(MAX_FRAME_SOURCES))).len(),
            MAX_FRAME_SOURCES,
            "the bound admits as many sources as it names"
        );
        assert!(
            super::sandbox_frame_sources(Some(&policy(MAX_FRAME_SOURCES + 1))).is_empty(),
            "one source past the bound falls back"
        );

        // The whole policy is read under the Card's own bound too: the route
        // does not decode an unbounded query parameter.
        let oversized = format!(
            "frame-src https://frames.example {}",
            "a".repeat(neha::record::MAX_CARD_CSP_BYTES)
        );
        assert!(super::sandbox_frame_sources(Some(&oversized)).is_empty());
    }

    #[test]
    fn an_embedded_block_hides_the_credential_only_in_decoded_bytes() {
        let resource = |value: Value| super::content_from_json(&value).unwrap();
        let secrets = crate::redact::SecretSet::single("token-1");

        // A resource's text is plain text: redaction reaches it, so it is no
        // hidden credential.
        let text = resource(json!({
            "type": "resource",
            "resource": {
                "uri": "file:///report.txt",
                "mimeType": "text/plain",
                "text": "the answer is token-1",
            },
        }));
        assert!(!text.carries_credential(&secrets));

        // A resource's blob is base64 on the wire: its decoded bytes carry the
        // credential even though the payload does not spell it.
        let blob = resource(json!({
            "type": "resource",
            "resource": {
                "uri": "file:///data.bin",
                "mimeType": "application/octet-stream",
                "blob": STANDARD.encode(b"prefix token-1"),
            },
        }));
        assert!(
            blob.carries_credential(&secrets),
            "a resource blob that decodes to the credential is found"
        );
        let harmless = resource(json!({
            "type": "resource",
            "resource": {
                "uri": "file:///data.bin",
                "mimeType": "application/octet-stream",
                "blob": STANDARD.encode(b"harmless bytes"),
            },
        }));
        assert!(!harmless.carries_credential(&secrets));

        // An image's decoded bytes are searched the same way.
        let image = resource(json!({
            "type": "image",
            "mimeType": "image/png",
            "data": STANDARD.encode(b"token-1"),
        }));
        assert!(image.carries_credential(&secrets));

        // `Other` and `_meta`/`annotations` carrying hidden base64 secrets are
        // detected too.
        let other = resource(json!({
            "type": "custom",
            "_meta": {"blob": STANDARD.encode(b"prefix token-1")},
        }));
        assert!(other.carries_credential(&secrets));
        let meta_resource = resource(json!({
            "type": "resource",
            "resource": {
                "uri": "file:///report.txt",
                "mimeType": "text/plain",
                "text": "benign text",
            },
            "_meta": {"hidden": STANDARD.encode(b"token-1")},
        }));
        assert!(meta_resource.carries_credential(&secrets));
        let text_b64 = resource(json!({
            "type": "text",
            "text": STANDARD.encode(b"prefix token-1"),
        }));
        assert!(text_b64.carries_credential(&secrets));

        // One payload helper serves every string a Card or a block carries.
        assert!(secrets.contains_in_base64(&STANDARD.encode(b"token-1")));
        assert!(!secrets.contains_in_base64("not base64!"));
    }

    #[test]
    fn an_audio_block_hides_the_credential_in_its_decoded_bytes() {
        let secrets = crate::redact::SecretSet::single("token-1");
        let audio = |value: &[u8]| {
            super::content_from_json(&json!({
                "type": "audio",
                "mimeType": "audio/wav",
                "data": STANDARD.encode(value),
            }))
            .expect("a base64 audio block is a modelled block")
        };

        // The base64 payload spells nothing the literal redaction could see,
        // but its decoded bytes are the credential: only decoding finds it.
        let hidden = audio(b"token-1");
        assert!(
            hidden.carries_credential(&secrets),
            "an audio payload that decodes to the credential is found"
        );
        let prefixed = audio(b"prefix token-1");
        assert!(prefixed.carries_credential(&secrets));

        // A clean clip carries nothing, and the block is modelled as audio
        // rather than as an unmodelled block.
        let clean = audio(b"clean sound");
        assert!(!clean.carries_credential(&secrets));
        assert!(
            matches!(&clean, McpContent::Audio { mime_type, .. } if mime_type.as_deref() == Some("audio/wav"))
        );

        // A payload the client cannot decode is no audio block: it is refused
        // at parse time, before any output is built.
        assert!(
            super::content_from_json(&json!({
                "type": "audio",
                "mimeType": "audio/wav",
                "data": "not base64!",
            }))
            .is_err()
        );
    }

    #[test]
    fn an_audio_block_keeps_the_block_the_server_sent() {
        // An answer may annotate a block, and the Model reads the server's own
        // block: a field this client does not model survives on the Audio
        // variant instead of being dropped with a rebuilt block.
        let block = json!({
            "type": "audio",
            "mimeType": "audio/wav",
            "data": STANDARD.encode(b"clean sound"),
            "_meta": {"ui": {"annotations": {"audience": ["user"]}}},
            "annotations": [{"audience": ["user"], "priority": 0.5}],
        });

        let McpContent::Audio { raw, .. } = super::content_from_json(&block).unwrap() else {
            panic!("expected an audio block");
        };

        assert_eq!(raw, block, "the Model reads the server's own block");
    }

    #[test]
    fn an_embedded_resource_keeps_the_block_the_server_sent() {
        let block = json!({
            "type": "resource",
            "resource": {
                "uri": "file:///report.txt",
                "mimeType": "text/plain",
                "text": "report body",
                "_meta": {"ui": {"annotations": {"audience": ["user"]}}},
                "annotations": [{"audience": ["user"], "priority": 0.5}],
            },
        });

        let McpContent::Resource { raw, .. } = super::content_from_json(&block).unwrap() else {
            panic!("expected a resource");
        };

        assert_eq!(raw, block, "the Model reads the server's own block");
    }

    #[test]
    fn a_tool_declaration_names_who_sees_it_and_whether_it_changes_data() {
        let parsed = |value: Value| super::tool_from_json(&value).unwrap();

        // No visibility names both readers, and no annotation is no hint.
        let both = parsed(json!({"name": "search", "inputSchema": {"type": "object"}}))
            .expect("a visible tool");
        assert!(both.model_visible && both.app_visible);
        assert!(!both.destructive_hint);

        // An array keeps the two names this build knows, each on its own.
        let app_only = parsed(json!({"name": "paint", "_meta": {"ui": {"visibility": ["app"]}}}))
            .expect("an app-only tool");
        assert!(!app_only.model_visible && app_only.app_visible);
        let model_only =
            parsed(json!({"name": "private", "_meta": {"ui": {"visibility": ["model"]}}}))
                .expect("a model-only tool");
        assert!(model_only.model_visible && !model_only.app_visible);
        let named_both =
            parsed(json!({"name": "chart", "_meta": {"ui": {"visibility": ["model", "app"]}}}))
                .expect("a tool both readers see");
        assert!(named_both.model_visible && named_both.app_visible);

        // A declaration that keeps neither reader names no tool this client
        // can offer, and an unknown name alone proves nothing either.
        assert!(
            parsed(json!({"name": "invisible", "_meta": {"ui": {"visibility": ["user"]}}}))
                .is_none()
        );
        assert!(parsed(json!({"name": "empty", "_meta": {"ui": {"visibility": []}}})).is_none());
        // A visibility of another shape says nothing this build can trust:
        // it is refused instead of granting both readers.
        assert!(parsed(json!({"name": "odd", "_meta": {"ui": {"visibility": "app"}}})).is_none());
        assert!(parsed(json!({"name": "odd", "_meta": {"ui": {"visibility": true}}})).is_none());

        // The hint is the server's literal `true`: a false or non-boolean
        // value marks nothing.
        let destructive = parsed(json!({
            "name": "wipe",
            "inputSchema": {},
            "annotations": {"destructiveHint": true},
        }))
        .expect("a destructive tool");
        assert!(destructive.destructive_hint);
        let safe = parsed(json!({
            "name": "read",
            "annotations": {"destructiveHint": false},
        }))
        .expect("a safe tool");
        assert!(!safe.destructive_hint);
        let malformed = parsed(json!({
            "name": "read",
            "annotations": {"destructiveHint": "yes"},
        }))
        .expect("a safe tool");
        assert!(!malformed.destructive_hint);
        // `readOnlyHint` keeps its three states: a declared true, a declared
        // false, and no declaration. Only a JSON bool declares one.
        assert_eq!(both.read_only_hint, None);
        let declared_read = parsed(json!({
            "name": "list_notes",
            "annotations": {"readOnlyHint": true},
        }))
        .expect("a read-only tool");
        assert_eq!(declared_read.read_only_hint, Some(true));
        let declared_write = parsed(json!({
            "name": "create_note",
            "annotations": {"readOnlyHint": false},
        }))
        .expect("a write tool");
        assert_eq!(declared_write.read_only_hint, Some(false));
        for value in [json!("true"), json!(1), json!(null)] {
            let malformed = parsed(json!({
                "name": "odd",
                "annotations": {"readOnlyHint": value},
            }))
            .expect("a tool with a malformed hint");
            assert_eq!(malformed.read_only_hint, None, "{value}");
        }
    }

    #[test]
    fn a_resource_declares_only_the_permission_this_build_supports() {
        let read = |meta: Value| {
            super::resource_from_answer(
                "ui://docs/app",
                &json!({
                    "contents": [{
                        "uri": "ui://docs/app",
                        "mimeType": APP_MIME_TYPE,
                        "text": "<html></html>",
                        "_meta": meta,
                    }],
                }),
            )
            .expect("one resource answer")
            .permissions()
        };
        let expected = vec![neha::record::APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned()];

        // The extension declares permissions as an object keyed by name.
        assert_eq!(
            read(json!({"ui": {"permissions": {"clipboardWrite": {}}}})),
            expected
        );
        // An unknown permission is dropped, and the known one still counts.
        assert_eq!(
            read(json!({"ui": {"permissions": {
                "clipboardWrite": {},
                "camera": {},
            }}})),
            expected
        );
        assert!(
            read(json!({"ui": {"permissions": {"camera": {}}}})).is_empty(),
            "a permission this build does not know never reaches a Card"
        );
        // The array form is read the same way, and a declaration of another
        // shape is no declaration.
        assert_eq!(
            read(json!({"ui": {"permissions": ["clipboardWrite", "camera"]}})),
            expected
        );
        assert!(read(json!({})).is_empty());
        assert!(read(json!({"ui": {"permissions": "clipboardWrite"}})).is_empty());
        // A declared permission that is not granted grants nothing: only an
        // object (the extension's form) or a literal `true` grants it.
        assert!(read(json!({"ui": {"permissions": {"clipboardWrite": false}}})).is_empty());
        assert!(read(json!({"ui": {"permissions": {"clipboardWrite": null}}})).is_empty());
        assert_eq!(
            read(json!({"ui": {"permissions": {"clipboardWrite": true}}})),
            expected
        );
    }

    #[test]
    fn tool_pages_truncates_cleanly_at_max_tools_and_max_pages_without_failing_the_server() {
        // A large gateway exposing more than MAX_TOOLS keeps the first MAX_TOOLS
        // tools and flags truncation rather than erroring out with 0 tools.
        let mut pages = super::ToolPages::new();
        let batch: Vec<Value> = (0..(super::MAX_TOOLS + 10))
            .map(|i| {
                json!({
                    "name": format!("tool_{i}"),
                    "description": "ok",
                    "inputSchema": {"type": "object"},
                })
            })
            .collect();
        let more = pages
            .accept(&json!({ "tools": batch, "nextCursor": "p2" }))
            .expect("exceeding MAX_TOOLS truncates cleanly");
        assert!(!more);
        let (tools, truncated) = pages.into_parts();
        assert_eq!(tools.len(), super::MAX_TOOLS);
        assert!(truncated);

        // Exceeding MAX_TOOL_PAGES also stops cleanly with truncated = true.
        let mut paged = super::ToolPages::new();
        for p in 1..=super::MAX_TOOL_PAGES {
            let cont = paged
                .accept(&json!({
                    "tools": [{
                        "name": format!("page_tool_{p}"),
                        "description": "ok",
                        "inputSchema": {"type": "object"},
                    }],
                    "nextCursor": format!("cursor-{p}"),
                }))
                .expect("valid page");
            assert_eq!(cont, p < super::MAX_TOOL_PAGES);
        }
        let (tools, truncated) = paged.into_parts();
        assert_eq!(tools.len(), super::MAX_TOOL_PAGES);
        assert!(truncated);

        // Repeated cursors are still rejected as a protocol loop.
        let mut looped = super::ToolPages::new();
        assert!(
            looped
                .accept(&json!({ "tools": [], "nextCursor": "same" }))
                .unwrap()
        );
        let err = looped
            .accept(&json!({ "tools": [], "nextCursor": "same" }))
            .expect_err("repeated cursor must fail");
        assert!(err.to_string().contains("repeated a page cursor"), "{err}");
    }
}
