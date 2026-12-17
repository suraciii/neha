//! Deterministic synthesis of an Agent Plugins package for one inline MCP server.
//!
//! A remote Streamable HTTP MCP server without an archive still becomes an
//! ordinary installed Plugin: [`synthesize_mcp_plugin`] answers the same file
//! map every package is read as, so the install takes the one pipeline of
//! [`validate`](super::validate), [`digest`](super::digest), and the stored
//! archive. The package names its one server `mcp` under `mcp.json`, and the
//! generated `plugin.json` carries the `ai.neha` client extension: the Neha
//! version range the package supports, its icon when it has one, and
//! `authRequiredServers` when the server's tools need a sign-in.
//!
//! Synthesis is deterministic: the same specification answers the same bytes,
//! and therefore the same digest. Header order follows the map's order, so two
//! specifications that differ only in how their headers were built answer the
//! same package.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::PluginError;
use super::validate::{
    AssetMediaType, CLIENT_EXTENSION, MAX_HOMEPAGE_BYTES, MAX_PACKAGE_ASSET_BYTES, MCP_SCHEMA,
    PLUGIN_SCHEMA, check_http_server, safe_homepage, safe_icon, valid_plugin_name,
    valid_server_name, validate,
};

/// The Neha version range a synthesized package declares.
pub const SYNTHESIZED_ENGINES: &str = ">=2026.12.0";
/// The version a synthesized package declares when the specification names none.
pub const DEFAULT_SYNTHESIZED_VERSION: &str = "1.0.0";
/// The `mcp.json` key of the one server a synthesized package configures.
const SERVER_KEY: &str = "mcp";
/// The most bytes a version the record can hold carries.
const MAX_VERSION_BYTES: usize = 128;

/// The fields a caller gives to synthesize one inline MCP Plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMcpPluginSpec {
    /// The display name the package's manifest normalizes the plugin name from.
    pub name: String,
    /// The version the package declares; `"1.0.0"` when absent.
    pub version: Option<String>,
    /// What the package is, when the caller knows.
    pub description: Option<String>,
    /// The package's homepage, when the caller knows.
    pub homepage: Option<String>,
    /// The Streamable HTTP endpoint a user's agents reach the server at.
    pub url: String,
    /// The visible headers the server configures, by name.
    pub headers: BTreeMap<String, String>,
    /// Whether the server's tools need a sign-in before they are usable.
    pub auth_required: bool,
    /// The icon's media type and bytes, when the package has one.
    pub icon: Option<(AssetMediaType, Vec<u8>)>,
}

/// Returns the plugin name a specification's raw name normalizes to, or why the
/// name cannot be a plugin's.
///
/// The name is trimmed and ASCII-lowercased and must follow the Agent Plugins
/// §5.5 name rules. It must also leave room for the server name `mcp.json`
/// derives: `<name>-mcp` is at most 32 letters, digits, or hyphens.
///
/// # Errors
///
/// Returns a message naming the rule the name breaks.
pub fn normalize_plugin_name(raw: &str) -> Result<String, String> {
    let name = raw.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Err("the plugin name is empty".to_owned());
    }
    if !valid_plugin_name(&name) {
        return Err(
            "the plugin name is not 1 to 64 lowercase letters, digits, `.`, or `-`, beginning \
             and ending with one, with no `--` or `..`"
                .to_owned(),
        );
    }
    let server = format!("{}-{}", name.replace('.', "-"), SERVER_KEY);
    if !valid_server_name(&server) {
        return Err(format!(
            "the plugin name `{name}` is too long: its MCP server `{server}` is more than 32 \
             letters, digits, or hyphens"
        ));
    }

    Ok(name)
}

/// Synthesizes the Agent Plugins 1.0.0 file map for one inline MCP server.
///
/// The answer carries `plugin.json`, `mcp.json`, and `assets/icon.<ext>` when
/// the specification has an icon. The URL and headers are checked by the same
/// helpers a package's `mcp.json` uses, and the generated files pass
/// [`validate`](super::validate) before they are answered.
///
/// # Errors
///
/// Returns [`PluginError::Spec`] when the name is unusable, the endpoint or a
/// header breaks the server rules, the homepage or version does not fit the
/// record, or the icon is not a safe image of its declared type.
pub fn synthesize_mcp_plugin(
    spec: &InlineMcpPluginSpec,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let name = normalize_plugin_name(&spec.name).map_err(PluginError::Spec)?;
    let version = spec_version(spec.version.as_deref()).map_err(PluginError::Spec)?;
    let description = spec.description.as_deref().filter(|text| !text.is_empty());
    let homepage = spec.homepage.as_deref().filter(|text| !text.is_empty());
    if let Some(homepage) = homepage
        && !safe_homepage(homepage)
    {
        return Err(PluginError::Spec(format!(
            "the plugin homepage is an http or https address of at most {MAX_HOMEPAGE_BYTES} \
             printable bytes with no credentials"
        )));
    }
    check_http_server(&spec.url, &spec.headers)
        .map_err(|reason| PluginError::Spec(format!("mcp.json: the server `mcp` {reason}")))?;
    let icon = spec_icon(spec.icon.as_ref())?;

    let manifest = manifest_object(
        &name,
        version,
        description,
        homepage,
        icon.as_ref().map(|(path, _)| path.as_str()),
        spec.auth_required,
    );
    let mcp = mcp_object(&spec.url, &spec.headers);
    let mut files = BTreeMap::new();
    files.insert("plugin.json".to_owned(), encode(&manifest, "plugin.json")?);
    files.insert("mcp.json".to_owned(), encode(&mcp, "mcp.json")?);
    if let Some((path, bytes)) = icon {
        files.insert(path, bytes);
    }
    // The package every caller installs goes through the same reader a
    // fetched archive does, so synthesis cannot answer a package that reader
    // would refuse or silently skip a part of.
    validate(&files).map_err(|_| {
        PluginError::Spec("the synthesized package does not pass package validation".to_owned())
    })?;

    Ok(files)
}

/// Returns the version the manifest declares, or why one cannot be kept.
///
/// A specification with no version, or an empty one, declares
/// [`DEFAULT_SYNTHESIZED_VERSION`]. Any other text is kept as the record keeps
/// it, whether or not it parses as SemVer, as an installed package's version
/// is.
fn spec_version(version: Option<&str>) -> Result<&str, String> {
    let Some(version) = version.filter(|text| !text.is_empty()) else {
        return Ok(DEFAULT_SYNTHESIZED_VERSION);
    };
    if version.len() > MAX_VERSION_BYTES || version.chars().any(char::is_control) {
        return Err(format!(
            "the plugin version is at most {MAX_VERSION_BYTES} printable bytes"
        ));
    }
    Ok(version)
}

/// Returns the icon's package path and bytes, or why the icon is refused.
fn spec_icon(
    icon: Option<&(AssetMediaType, Vec<u8>)>,
) -> Result<Option<(String, Vec<u8>)>, PluginError> {
    let Some((media_type, bytes)) = icon else {
        return Ok(None);
    };
    if bytes.len() as u64 > MAX_PACKAGE_ASSET_BYTES {
        return Err(PluginError::Spec(format!(
            "the plugin icon is more than {MAX_PACKAGE_ASSET_BYTES} bytes"
        )));
    }
    // The declared type and the bytes must agree, and an SVG is held to the
    // strict safety check every remote icon takes.
    if safe_icon(bytes) != Some(*media_type) {
        return Err(PluginError::Spec(
            "the plugin icon is not an SVG, PNG, JPEG, or WebP image of its declared type, or an \
             SVG carries content the client refuses"
                .to_owned(),
        ));
    }

    Ok(Some((
        format!("assets/icon.{}", media_type.extension()),
        bytes.clone(),
    )))
}

/// Builds the `plugin.json` object.
fn manifest_object(
    name: &str,
    version: &str,
    description: Option<&str>,
    homepage: Option<&str>,
    icon: Option<&str>,
    auth_required: bool,
) -> Map<String, Value> {
    let mut extension = Map::new();
    if let Some(icon) = icon {
        extension.insert("icon".to_owned(), json!(icon));
    }
    extension.insert("engines".to_owned(), json!({"neha": SYNTHESIZED_ENGINES}));
    if auth_required {
        extension.insert("authRequiredServers".to_owned(), json!([SERVER_KEY]));
    }
    let mut extensions = Map::new();
    extensions.insert(CLIENT_EXTENSION.to_owned(), Value::Object(extension));

    let mut manifest = Map::new();
    manifest.insert("$schema".to_owned(), json!(PLUGIN_SCHEMA));
    manifest.insert("name".to_owned(), json!(name));
    manifest.insert("version".to_owned(), json!(version));
    if let Some(description) = description {
        manifest.insert("description".to_owned(), json!(description));
    }
    if let Some(homepage) = homepage {
        manifest.insert("homepage".to_owned(), json!(homepage));
    }
    manifest.insert("extensions".to_owned(), Value::Object(extensions));

    manifest
}

/// Builds the `mcp.json` object for the one server.
fn mcp_object(url: &str, headers: &BTreeMap<String, String>) -> Map<String, Value> {
    let mut server = Map::new();
    server.insert("type".to_owned(), json!("streamable-http"));
    server.insert("url".to_owned(), json!(url));
    if !headers.is_empty() {
        // Header names keep the map's order, so two maps with the same
        // headers answer the same bytes.
        server.insert("headers".to_owned(), json!(headers));
    }
    let mut servers = Map::new();
    servers.insert(SERVER_KEY.to_owned(), Value::Object(server));

    let mut mcp = Map::new();
    mcp.insert("$schema".to_owned(), json!(MCP_SCHEMA));
    mcp.insert("mcpServers".to_owned(), Value::Object(servers));

    mcp
}

/// Encodes one package document deterministically.
fn encode(object: &Map<String, Value>, what: &str) -> Result<Vec<u8>, PluginError> {
    serde_json::to_vec(object)
        .map_err(|_| PluginError::Spec(format!("the {what} could not be written")))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{
        DEFAULT_SYNTHESIZED_VERSION, InlineMcpPluginSpec, SYNTHESIZED_ENGINES,
        normalize_plugin_name, synthesize_mcp_plugin,
    };
    use crate::plugins::{
        AssetMediaType, MCP_SCHEMA, PLUGIN_SCHEMA, PackageTransport, PluginError, digest, validate,
    };

    /// The leading bytes of a small PNG.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    /// A safe icon SVG.
    const SVG: &[u8] = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><rect width="1" height="1"/></svg>"#;

    fn spec() -> InlineMcpPluginSpec {
        InlineMcpPluginSpec {
            name: "drawio".to_owned(),
            version: None,
            description: Some("Create and edit interactive diagrams.".to_owned()),
            homepage: Some("https://www.drawio.com/".to_owned()),
            url: "https://mcp.draw.io/mcp".to_owned(),
            headers: BTreeMap::new(),
            auth_required: false,
            icon: None,
        }
    }

    #[test]
    fn synthesis_is_deterministic_and_validates() {
        let mut one = spec();
        one.headers = BTreeMap::from([
            ("X-Tenant".to_owned(), "public-tenant".to_owned()),
            ("X-Region".to_owned(), "eu".to_owned()),
        ]);
        let mut other = one.clone();
        other.headers = other
            .headers
            .iter()
            .rev()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();

        let first = synthesize_mcp_plugin(&one).unwrap();
        let second = synthesize_mcp_plugin(&other).unwrap();

        assert_eq!(first, second, "header construction order is not identity");
        assert_eq!(digest(&first), digest(&second));
        assert_eq!(
            first.keys().map(String::as_str).collect::<Vec<_>>(),
            ["mcp.json", "plugin.json"]
        );

        let manifest: serde_json::Value = serde_json::from_slice(&first["plugin.json"]).unwrap();
        assert_eq!(manifest["$schema"], PLUGIN_SCHEMA);
        assert_eq!(manifest["name"], "drawio");
        assert_eq!(manifest["version"], DEFAULT_SYNTHESIZED_VERSION);
        assert_eq!(
            manifest["description"],
            "Create and edit interactive diagrams."
        );
        assert_eq!(manifest["homepage"], "https://www.drawio.com/");
        let extension = &manifest["extensions"]["ai.neha"];
        assert_eq!(extension["engines"]["neha"], SYNTHESIZED_ENGINES);
        assert_eq!(extension.get("icon"), None);
        assert_eq!(extension.get("authRequiredServers"), None);

        let mcp: serde_json::Value = serde_json::from_slice(&first["mcp.json"]).unwrap();
        assert_eq!(mcp["$schema"], MCP_SCHEMA);
        assert_eq!(
            mcp["mcpServers"]["mcp"],
            json!({
                "type": "streamable-http",
                "url": "https://mcp.draw.io/mcp",
                "headers": {"X-Tenant": "public-tenant", "X-Region": "eu"},
            })
        );

        let package = validate(&first).unwrap();
        assert_eq!(package.manifest.name, "drawio");
        assert_eq!(
            package.manifest.version.as_deref(),
            Some(DEFAULT_SYNTHESIZED_VERSION)
        );
        assert_eq!(package.servers.len(), 1);
        assert_eq!(package.servers[0].key, "mcp");
        assert_eq!(package.servers[0].name, "drawio-mcp");
        assert!(!package.servers[0].auth_required);
        match &package.servers[0].transport {
            PackageTransport::Http { url, headers } => {
                assert_eq!(url, "https://mcp.draw.io/mcp");
                assert_eq!(headers, &one.headers);
            }
            other => panic!("unexpected transport: {other:?}"),
        }
        assert!(package.skipped.is_empty(), "{:?}", package.skipped);
    }

    #[test]
    fn synthesis_declares_auth_required_headers_and_icon() {
        let mut one = spec();
        one.version = Some("2.1.0".to_owned());
        one.headers = BTreeMap::from([("X-Tenant".to_owned(), "public-tenant".to_owned())]);
        one.auth_required = true;
        one.icon = Some((AssetMediaType::Svg, SVG.to_vec()));

        let files = synthesize_mcp_plugin(&one).unwrap();

        assert!(files.contains_key("assets/icon.svg"));
        let manifest: serde_json::Value = serde_json::from_slice(&files["plugin.json"]).unwrap();
        assert_eq!(manifest["version"], "2.1.0");
        assert_eq!(manifest["extensions"]["ai.neha"]["icon"], "assets/icon.svg");
        assert_eq!(
            manifest["extensions"]["ai.neha"]["authRequiredServers"],
            json!(["mcp"])
        );
        let package = validate(&files).unwrap();
        assert!(package.servers[0].auth_required);
        assert_eq!(
            package.icon.as_ref().map(|icon| icon.path.as_str()),
            Some("assets/icon.svg")
        );
        assert_eq!(
            package.icon.as_ref().map(|icon| icon.media_type()),
            Some("image/svg+xml")
        );
        assert_eq!(package.engines.unwrap().to_string(), SYNTHESIZED_ENGINES);

        // A PNG icon takes its extension from its media type.
        let mut png = spec();
        png.icon = Some((AssetMediaType::Png, PNG.to_vec()));
        let files = synthesize_mcp_plugin(&png).unwrap();
        assert!(files.contains_key("assets/icon.png"));
        let manifest: serde_json::Value = serde_json::from_slice(&files["plugin.json"]).unwrap();
        assert_eq!(manifest["extensions"]["ai.neha"]["icon"], "assets/icon.png");
        let package = validate(&files).unwrap();
        assert_eq!(
            package.icon.as_ref().map(|icon| icon.media_type()),
            Some("image/png")
        );
    }

    #[test]
    fn a_name_is_normalized_and_unusable_names_are_refused() {
        assert_eq!(normalize_plugin_name("  Draw.IO  ").unwrap(), "draw.io");
        assert_eq!(normalize_plugin_name("draw.io").unwrap(), "draw.io");
        assert_eq!(
            normalize_plugin_name(&"a".repeat(28)).unwrap(),
            "a".repeat(28)
        );

        for (raw, expected) in [
            ("", "empty"),
            ("   ", "empty"),
            ("draw io", "lowercase letters"),
            ("-drawio", "lowercase letters"),
            ("drawio-", "lowercase letters"),
            ("draw--io", "lowercase letters"),
            ("draw..io", "lowercase letters"),
            ("dräwio", "lowercase letters"),
            (&"a".repeat(29), "too long"),
            (&"a".repeat(65), "lowercase letters"),
        ] {
            let error = normalize_plugin_name(raw).unwrap_err();

            assert!(error.contains(expected), "{raw:?}: {error}");
        }

        let mut one = spec();
        one.name = "Draw IO".to_owned();
        let error = synthesize_mcp_plugin(&one).unwrap_err();
        assert!(matches!(error, PluginError::Spec(_)), "{error}");
        assert!(error.to_string().contains("lowercase letters"), "{error}");
    }

    #[test]
    fn an_unusable_endpoint_or_header_is_refused() {
        for url in [
            "",
            "http://example.com/mcp",
            "https://user:secret@example.com/mcp",
            "https://example.com/mcp?access_token=secret",
            "https://example.com/mcp#fragment",
            "ftp://example.com/mcp",
        ] {
            let mut one = spec();
            one.url = url.to_owned();
            let error = synthesize_mcp_plugin(&one).unwrap_err();

            assert!(matches!(error, PluginError::Spec(_)), "{url:?}: {error}");
            assert!(error.to_string().contains("url"), "{url:?}: {error}");
            assert!(!error.to_string().contains("secret"), "{url:?}: {error}");
        }

        // Loopback HTTP stays available for a local server.
        let mut local = spec();
        local.url = "http://127.0.0.1:9000/mcp".to_owned();
        assert!(synthesize_mcp_plugin(&local).is_ok());

        for (name, value, expected) in [
            ("Authorization", "Bearer secret", "credential"),
            ("X-Api-Key", "secret", "credential"),
            ("Cookie", "session=secret", "credential"),
            ("Accept", "application/json", "supplies itself"),
            ("X-Tenant", "one\nX-Evil: two", "valid HTTP header"),
            ("X Tenant", "ok", "valid HTTP header"),
            ("", "ok", "valid HTTP header"),
        ] {
            let mut one = spec();
            one.headers = BTreeMap::from([(name.to_owned(), value.to_owned())]);
            let error = synthesize_mcp_plugin(&one).unwrap_err();

            assert!(matches!(error, PluginError::Spec(_)), "{name:?}: {error}");
            assert!(error.to_string().contains(expected), "{name:?}: {error}");
            assert!(
                !error.to_string().contains("Bearer secret"),
                "a header value is never echoed: {error}"
            );
        }

        // One name under two spellings is one header named twice.
        let mut duplicate = spec();
        duplicate.headers = BTreeMap::from([
            ("X-Tenant".to_owned(), "one".to_owned()),
            ("x-tenant".to_owned(), "two".to_owned()),
        ]);
        let error = synthesize_mcp_plugin(&duplicate).unwrap_err();
        assert!(error.to_string().contains("named twice"), "{error}");
    }

    #[test]
    fn an_invalid_icon_is_refused() {
        let mut one = spec();
        one.icon = Some((AssetMediaType::Png, SVG.to_vec()));
        let error = synthesize_mcp_plugin(&one).unwrap_err();
        assert!(error.to_string().contains("icon"), "{error}");

        let mut oversized = spec();
        oversized.icon = Some((
            AssetMediaType::Png,
            vec![0_u8; crate::plugins::MAX_PACKAGE_ASSET_BYTES as usize + 1],
        ));
        let error = synthesize_mcp_plugin(&oversized).unwrap_err();
        assert!(error.to_string().contains("icon"), "{error}");

        for svg in [
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><body/></foreignObject></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="javascript:alert(1)"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="data:image/svg+xml,<svg/&gt;"/></svg>"#,
        ] {
            let mut one = spec();
            one.icon = Some((AssetMediaType::Svg, svg.as_bytes().to_vec()));
            let error = synthesize_mcp_plugin(&one).unwrap_err();

            assert!(error.to_string().contains("icon"), "{svg}: {error}");
        }
    }

    #[test]
    fn a_homepage_or_version_that_cannot_be_kept_is_refused() {
        for homepage in [
            format!("https://example.com/{}", "a".repeat(2048)),
            "javascript:alert(1)".to_owned(),
            "data:text/html,<script>alert(1)</script>".to_owned(),
            "https://user:secret@example.com/".to_owned(),
            "https://example.com/a b".to_owned(),
            "not a url".to_owned(),
        ] {
            let mut one = spec();
            one.homepage = Some(homepage.clone());
            let error = synthesize_mcp_plugin(&one).unwrap_err();
            assert!(
                error.to_string().contains("homepage"),
                "{homepage}: {error}"
            );
            assert!(
                !error.to_string().contains("secret"),
                "{homepage}: a credential is never repeated: {error}"
            );
        }

        let mut one = spec();
        one.version = Some("1.0.0\n".to_owned());
        let error = synthesize_mcp_plugin(&one).unwrap_err();
        assert!(error.to_string().contains("version"), "{error}");

        // A version that is not SemVer is kept as the record keeps it.
        let mut one = spec();
        one.version = Some("release-2026.12".to_owned());
        let files = synthesize_mcp_plugin(&one).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&files["plugin.json"]).unwrap();
        assert_eq!(manifest["version"], "release-2026.12");

        // An empty version falls back to the default.
        let mut one = spec();
        one.version = Some(String::new());
        let files = synthesize_mcp_plugin(&one).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&files["plugin.json"]).unwrap();
        assert_eq!(manifest["version"], DEFAULT_SYNTHESIZED_VERSION);
    }

    #[test]
    fn a_spec_without_a_description_or_homepage_omits_both() {
        let mut one = spec();
        one.description = None;
        one.homepage = None;
        let files = synthesize_mcp_plugin(&one).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&files["plugin.json"]).unwrap();
        assert_eq!(manifest.get("description"), None);
        assert_eq!(manifest.get("homepage"), None);
        assert_eq!(manifest["$schema"], PLUGIN_SCHEMA);
    }
}
