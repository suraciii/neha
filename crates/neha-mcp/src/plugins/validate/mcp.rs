//! MCP configuration interpretation and validation.
//!
//! This module owns the Agent Plugins `mcp.json` schema, the package MCP
//! vocabulary, and the rules that keep a server configuration safe to record
//! and reach. Space no longer launches `stdio` servers: an entry that declares
//! one is skipped with fixed migration guidance, as §7.2.2 isolates one server
//! entry.

use std::collections::{BTreeMap, HashSet};

use crate::mcp::{HeaderClass, STDIO_REFUSAL, header_class};

use super::super::source;

/// The MCP configuration schema of Agent Plugins 1.0.0, which this Space
/// synthesizes and reads by default.
pub const MCP_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
/// The MCP configuration schema of Agent Plugins 1.1.0.
pub(super) const MCP_SCHEMA_1_1: &str = "https://agent-plugins.org/schemas/1.1.0/mcp.schema.json";
/// The MCP configuration schema versions this Space reads.
pub const MCP_SCHEMAS: [&str; 2] = [MCP_SCHEMA, MCP_SCHEMA_1_1];
/// One MCP server a package configures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageServer {
    /// The key the server is configured under in `mcp.json`.
    pub key: String,
    /// The name the Space registers the server under.
    pub name: String,
    /// How the server is reached.
    pub transport: PackageTransport,
    /// Whether this package declares that the server's tools need a sign-in
    /// before they are usable.
    pub auth_required: bool,
}

/// How a package's MCP server is reached: §7.2.1.
///
/// Space reaches every package server over Streamable HTTP. The retired `stdio`
/// transport is not a variant: a package entry that declares one is skipped
/// with [`STDIO_REFUSAL`] rather than kept as an unreachable server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageTransport {
    /// Streamable HTTP: a server that runs elsewhere.
    Http {
        /// The server's endpoint.
        url: String,
        /// The headers the package configures, by name.
        headers: BTreeMap<String, String>,
    },
}

/// The fields a Streamable HTTP server entry may carry: §7.2.1.
const HTTP_SERVER_FIELDS: [&str; 3] = ["type", "url", "headers"];

/// Reads `mcp.json`: the closed schema of §7.2.1, one server entry at a time.
///
/// A `mcp.json` that breaks the top-level rules is reported in `skipped` and
/// disables only MCP, as §7.2.2 requires: the rest of the package still loads
/// and [`super::Package::servers`] stays empty.
pub(super) fn read_servers(
    files: &BTreeMap<String, Vec<u8>>,
    plugin: &str,
    expected_schema: Option<&str>,
    skipped: &mut Vec<String>,
) -> Vec<PackageServer> {
    match parse_servers(files, plugin, expected_schema, skipped) {
        Ok(servers) => servers,
        Err(reason) => {
            skipped.push(format!("mcp.json: {reason}"));
            Vec::new()
        }
    }
}

/// Reads a host manifest package's root `.mcp.json` as read-only compatibility.
///
/// Real Claude and Cursor plugins carry their MCP configuration in `.mcp.json`,
/// without the Agent Plugins `$schema` and sometimes without a `type` field.
/// The file is read as data only when the package has no root `plugin.json` and
/// no standard `mcp.json`; its entries still follow the [`PackageTransport`]
/// rules, unknown fields are reported and ignored, and an invalid entry is
/// skipped. No host script, hook, or command is ever run.
pub(super) fn read_host_servers(
    files: &BTreeMap<String, Vec<u8>>,
    plugin: &str,
    skipped: &mut Vec<String>,
) -> Vec<PackageServer> {
    match parse_host_servers(files, plugin, skipped) {
        Ok(servers) => servers,
        Err(reason) => {
            skipped.push(format!(".mcp.json: {reason}"));
            Vec::new()
        }
    }
}

/// Parses `mcp.json`, or names why MCP is disabled.
fn parse_servers(
    files: &BTreeMap<String, Vec<u8>>,
    plugin: &str,
    expected_schema: Option<&str>,
    skipped: &mut Vec<String>,
) -> Result<Vec<PackageServer>, String> {
    let Some(bytes) = files.get("mcp.json") else {
        // A missing fixed location is not an error (§6.2).
        return Ok(Vec::new());
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err("it is not text".to_owned());
    };
    let document: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("it is not JSON: {error}"))?;
    let Some(fields) = document.as_object() else {
        return Err("it is not a JSON object".to_owned());
    };
    let schema = fields.get("$schema").and_then(serde_json::Value::as_str);
    // §10.1: the MCP configuration must target the version `plugin.json`
    // targets. A host manifest pins no Agent Plugins version, so its package
    // may use either version this Space reads.
    match expected_schema {
        Some(expected) if schema != Some(expected) => {
            return Err(format!(
                "its `$schema` is not {expected}, the version `plugin.json` names"
            ));
        }
        None if !schema.is_some_and(|schema| MCP_SCHEMAS.contains(&schema)) => {
            return Err(format!(
                "its `$schema` is not {}, which are the versions this Space reads",
                MCP_SCHEMAS.join(" or ")
            ));
        }
        _ => {}
    }
    for field in fields.keys() {
        if !matches!(field.as_str(), "$schema" | "mcpServers") {
            return Err(format!(
                "its top-level field `{field}` is not part of the MCP configuration"
            ));
        }
    }
    let Some(entries) = fields
        .get("mcpServers")
        .and_then(serde_json::Value::as_object)
    else {
        return Err("its `mcpServers` field is not an object of server entries".to_owned());
    };

    let mut servers = Vec::new();
    let mut names = HashSet::new();
    for (key, entry) in entries {
        if is_stdio_entry(entry) {
            skipped.push(format!("mcp.json: {STDIO_REFUSAL}"));
            continue;
        }
        let transport = match read_server(entry) {
            Ok(transport) => transport,
            // One invalid entry skips one server and leaves the rest (§7.2.2).
            Err(reason) => {
                skipped.push(format!("mcp.json: the server `{key}` {reason}"));
                continue;
            }
        };
        push_server(
            key,
            plugin,
            transport,
            &mut servers,
            &mut names,
            "mcp.json",
            skipped,
        );
    }

    Ok(servers)
}

/// Parses a host manifest package's root `.mcp.json`.
///
/// Host compatibility is tolerant at the document's edges: a top-level field
/// outside `$schema` and `mcpServers` is reported and ignored, and an entry may
/// carry host fields this Space does not read. The server definitions
/// themselves are checked by the same readers a standard `mcp.json` uses.
fn parse_host_servers(
    files: &BTreeMap<String, Vec<u8>>,
    plugin: &str,
    skipped: &mut Vec<String>,
) -> Result<Vec<PackageServer>, String> {
    let Some(bytes) = files.get(".mcp.json") else {
        return Ok(Vec::new());
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err("it is not text".to_owned());
    };
    let document: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("it is not JSON: {error}"))?;
    let Some(fields) = document.as_object() else {
        return Err("it is not a JSON object".to_owned());
    };
    for field in fields.keys() {
        if !matches!(field.as_str(), "$schema" | "mcpServers") {
            skipped.push(format!(
                ".mcp.json: the top-level field `{field}` is not part of the MCP configuration, \
                 so it is ignored"
            ));
        }
    }
    let Some(entries) = fields
        .get("mcpServers")
        .and_then(serde_json::Value::as_object)
    else {
        return Err("its `mcpServers` field is not an object of server entries".to_owned());
    };

    let mut servers = Vec::new();
    let mut names = HashSet::new();
    for (key, entry) in entries {
        if is_stdio_entry(entry) {
            skipped.push(format!(".mcp.json: {STDIO_REFUSAL}"));
            continue;
        }
        let transport = match read_host_server(key, entry, skipped) {
            Ok(transport) => transport,
            Err(reason) => {
                skipped.push(format!(".mcp.json: the server `{key}` {reason}"));
                continue;
            }
        };
        push_server(
            key,
            plugin,
            transport,
            &mut servers,
            &mut names,
            ".mcp.json",
            skipped,
        );
    }

    Ok(servers)
}

/// Reads one entry of a host manifest package's root `.mcp.json`.
///
/// The host format may omit `type`: an entry with `url` is Streamable HTTP,
/// and `http` is the host spelling of the same transport. A stdio entry (a
/// `stdio` type or a `command` shape) was already skipped with the migration
/// guidance. The entry is then read by the standard [`read_http_server`], so
/// its URL and headers keep the same rules. A field outside the HTTP server's
/// closed field set is reported and ignored rather than echoed.
fn read_host_server(
    key: &str,
    entry: &serde_json::Value,
    skipped: &mut Vec<String>,
) -> Result<PackageTransport, String> {
    let Some(fields) = entry.as_object() else {
        return Err("is not a JSON object".to_owned());
    };
    match fields.get("type") {
        Some(serde_json::Value::String(kind)) => match kind.as_str() {
            "streamable-http" | "http" => {}
            "sse" => {
                return Err("uses the sse transport, which this Space does not support".to_owned());
            }
            other => return Err(format!("names the unknown transport `{other}`")),
        },
        Some(_) => return Err("names a `type` that is not text".to_owned()),
        None if fields.contains_key("url") && !fields.contains_key("command") => {}
        None => {
            return Err(
                "names no `type`, and is neither a `url` server nor a `command` server".to_owned(),
            );
        }
    }
    let mut known = serde_json::Map::new();
    known.insert(
        "type".to_owned(),
        serde_json::Value::String("streamable-http".to_owned()),
    );
    for (field, value) in fields {
        if field == "type" {
            continue;
        }
        if HTTP_SERVER_FIELDS.contains(&field.as_str()) {
            known.insert(field.clone(), value.clone());
        } else {
            skipped.push(format!(
                ".mcp.json: the server `{key}` names the field `{field}`, which this Space does \
                 not read, so it is ignored"
            ));
        }
    }
    read_http_server(&known)
}

/// Whether one server entry declares the retired stdio transport.
///
/// A standard `mcp.json` entry names it with `type: "stdio"`; a host `.mcp.json`
/// entry may omit `type` and carry a `command` instead. Either shape is one
/// skipped entry, reported with the fixed migration guidance and without
/// echoing its command, environment, or name.
fn is_stdio_entry(entry: &serde_json::Value) -> bool {
    let Some(fields) = entry.as_object() else {
        return false;
    };
    match fields.get("type") {
        Some(serde_json::Value::String(kind)) => kind == "stdio",
        Some(_) => false,
        None => fields.contains_key("command") && !fields.contains_key("url"),
    }
}

/// Records one read server under its plugin-qualified name, or reports why the
/// Space cannot register it.
fn push_server(
    key: &str,
    plugin: &str,
    transport: PackageTransport,
    servers: &mut Vec<PackageServer>,
    names: &mut HashSet<String>,
    path: &str,
    skipped: &mut Vec<String>,
) {
    // The name the Space registers a server under is the plugin's name and the
    // entry's key: periods are not registerable, so they become hyphens.
    if !valid_server_key(key) {
        skipped.push(format!(
            "{path}: the server `{key}` is keyed by something other than letters, digits, \
             hyphens, or underscores"
        ));
        return;
    }
    let name = format!("{}-{}", plugin.replace('.', "-"), key);
    if !valid_server_name(&name) {
        // A name is never truncated to fit: a server the Space cannot name is
        // reported, not silently renamed.
        skipped.push(format!(
            "{path}: the server `{key}` is named `{name}`, which is not 1 to 32 letters, \
             digits, or hyphens"
        ));
    } else if !names.insert(name.clone()) {
        skipped.push(format!(
            "{path}: the server `{key}` is named `{name}` twice"
        ));
    } else {
        servers.push(PackageServer {
            key: key.to_owned(),
            name,
            transport,
            auth_required: false,
        });
    }
}

/// Reads one server entry, or reports why it is invalid.
fn read_server(entry: &serde_json::Value) -> Result<PackageTransport, String> {
    let Some(fields) = entry.as_object() else {
        return Err("is not a JSON object".to_owned());
    };
    let transport = fields.get("type").and_then(serde_json::Value::as_str);
    let Some(transport) = transport else {
        return Err("names no `type`".to_owned());
    };
    match transport {
        "streamable-http" => read_http_server(fields),
        // The deprecated HTTP+SSE transport is unsupported and its entries are
        // skipped rather than refused (§7.2.2).
        "sse" => Err("uses the sse transport, which this Space does not support".to_owned()),
        other => Err(format!("names the unknown transport `{other}`")),
    }
}

/// Reads a Streamable HTTP server entry: §7.2.1.
fn read_http_server(
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<PackageTransport, String> {
    for field in fields.keys() {
        if !HTTP_SERVER_FIELDS.contains(&field.as_str()) {
            return Err(format!("names the unknown field `{field}`"));
        }
    }
    let Some(url) = fields.get("url").and_then(serde_json::Value::as_str) else {
        return Err("names no `url`".to_owned());
    };
    if !valid_server_url(url) {
        // The URL is not repeated: it may carry user information, which a
        // report shown to an admin must not print.
        return Err(
            "names a `url` that is not an absolute https address, or http on a loopback address, \
             and carries no user information, query string, or fragment"
                .to_owned(),
        );
    }
    let mut headers = BTreeMap::new();
    let mut seen = HashSet::new();
    match fields.get("headers") {
        None => {}
        Some(serde_json::Value::Object(configured)) => {
            for (name, value) in configured {
                let Some(value) = value.as_str() else {
                    return Err(format!("the header `{name}` is not text"));
                };
                // Header names are case-insensitive, so the same name under
                // two spellings is one header named twice.
                if !valid_header_name(name)
                    || !valid_header_value(name)
                    || !valid_header_value(value)
                    || !seen.insert(name.to_ascii_lowercase())
                {
                    return Err(format!(
                        "the header `{name}` is not a valid HTTP header field, or is named twice"
                    ));
                }
                headers.insert(name.clone(), value.to_owned());
            }
        }
        Some(_) => return Err("the `headers` field is not a JSON object".to_owned()),
    }

    Ok(PackageTransport::Http {
        url: url.to_owned(),
        headers,
    })
}

/// Checks one Streamable HTTP endpoint and its headers for a package a caller
/// synthesizes or an index offers inline.
///
/// The endpoint follows §7.2.1's URL rule and each header the server schema's
/// shape, checked by the same helpers [`read_http_server`] uses. The Space's
/// header policy follows: a header that could carry a credential, or one the
/// Space supplies itself, is refused rather than installed and silently
/// dropped. The reason names the field, and never the URL or a header's value.
pub(crate) fn check_http_server(
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<(), String> {
    if !valid_server_url(url) {
        return Err(
            "names a `url` that is not an absolute https address, or http on a loopback \
             address, and carries no user information, query string, or fragment"
                .to_owned(),
        );
    }
    let mut seen = HashSet::with_capacity(headers.len());
    for (name, value) in headers {
        // Header names are case-insensitive, so the same name under two
        // spellings is one header named twice.
        if !valid_header_name(name)
            || !valid_header_value(name)
            || !valid_header_value(value)
            || !seen.insert(name.to_ascii_lowercase())
        {
            return Err(format!(
                "names the header `{name}`, which is not a valid HTTP header field, or is named \
                 twice"
            ));
        }
        match header_class(name) {
            Some(HeaderClass::Credential) => {
                return Err(format!(
                    "configures the header `{name}`, which could carry a credential; a package \
                     configures only visible headers"
                ));
            }
            Some(HeaderClass::Generated) => {
                return Err(format!(
                    "configures the header `{name}`, which the Space supplies itself"
                ));
            }
            None => {}
        }
    }

    Ok(())
}

/// Whether the URL is one a server may be reached at: §7.2.1.
///
/// The package schema validation uses the same rule as the archive fetch: a URL
/// that carries a query string is refused, because a query may carry a
/// credential into the record (an endpoint configured as
/// `?access_token=…`), and a report must never preserve it.
pub(crate) fn valid_server_url(url: &str) -> bool {
    neha::record::McpServerAdded::valid_url(url)
        && reqwest::Url::parse(url).is_ok_and(|address| source::addressable(&address))
}

/// Whether the header name is an HTTP token: RFC 9110.
pub(crate) fn valid_header_name(name: &str) -> bool {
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

/// Whether the text holds no character that would end the header field.
pub(crate) fn valid_header_value(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

/// Whether the key is one a server may be configured under.
fn valid_server_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Whether the name is one the Space registers a server under.
pub(crate) fn valid_server_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[cfg(test)]
mod tests;
