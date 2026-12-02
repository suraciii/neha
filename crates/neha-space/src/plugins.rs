//! Agent Plugins packages.
//!
//! A package is data: a `plugin.json` manifest, skills under `skills/`, and
//! MCP servers in `mcp.json`. This module reads a package without running
//! anything from it, validates it against the Agent Plugins 1.0.0 rules, and
//! returns what the Space may register.
//!
//! Two readers produce the same thing — a map of package-relative paths to
//! their bytes — so one validator serves every source: [`fetch_archive`] reads
//! the tarball of a repository pinned to a commit, and
//! [`read_authorized_directory`] reads a directory the Space is allowed to
//! install from. [`extract_archive`] unpacks bytes a caller fetched itself. Each
//! applies [`MAX_PACKAGE_FILES`] regular files, [`MAX_PACKAGE_ENTRIES`]
//! entries, and [`MAX_PACKAGE_FILE_BYTES`] and [`MAX_PACKAGE_BYTES`] while it
//! reads, so a package cannot cost more than [`MAX_PACKAGE_BYTES`] however it
//! arrives and however it compresses.
//!
//! [`authorize_source`] decides which source the Space may install from: a
//! directory source must resolve to an allowed directory or below it, and a
//! repository source must share scheme, host, and port with an allowed URL and
//! name a path at or below that URL's. [`fetch_archive`] applies the same rule
//! to the archive address and to every redirect before following it.
//!
//! On Linux, [`read_authorized_directory`] binds the bytes it reads to the
//! object the authorization resolved: it opens the canonical root once as a
//! directory, without following a final symbolic link and without waiting on
//! one, and then walks it through the opened descriptor — `/proc/self/fd` —
//! opening every child relative to its parent's descriptor with `O_NOFOLLOW`
//! (and `O_DIRECTORY` for a directory). A path component swapped after the
//! check is therefore not followed, and a FIFO at the root or in place of a
//! file is refused instead of waited on. The root-identity check reads the
//! opened descriptor back to the path of the object it holds, which `/proc`
//! provides; macOS names descriptors under `/dev/fd` but devfs answers no
//! `readlink` for those entries, so the check cannot be made there. A
//! directory source is therefore supported on Linux only: every other
//! platform, macOS among them, refuses one with [`PluginError::Read`] before
//! opening anything, and a repository source installs the same package.
//!
//! [`validate`] reads that map against the Agent Plugins 1.0.0 specification at
//! <https://agent-plugins.org/>. The manifest is fatal: a `plugin.json` that
//! breaks the closed schema of §5 rejects the whole package. Whatever the
//! specification isolates to one component — a `mcp.json` that breaks its
//! top-level rules, an invalid skill, an invalid or unsupported MCP server
//! entry — is reported in [`Package::skipped`] and the rest of the package
//! still loads, as §7.2.2 and §11.3 require.
//!
//! Three readings of the specification are narrowed here:
//!
//! - A repository source names one git commit object id, never a branch or a
//!   tag: what a package holds may not change under the digest the record
//!   keeps. A branch or tag name is refused when the source is parsed.
//! - §4.1 allows a symlink that resolves inside the plugin root. A symlink in a
//!   package directory is reported in [`Package::skipped`] and not followed
//!   instead: what it resolves to is not package data, and a package is
//!   inspectable without following one.
//! - §9.2 expands `${PLUGIN_ROOT}` and `${PLUGIN_DATA}` in every `cwd`. The
//!   record keeps the working directory symbolic: relative to the one root its
//!   leading form names, with any further placeholder and every `..` left in
//!   the relative text, so it stays meaningful when the home moves. The roots
//!   the placeholders name do not exist while a package is only read, and a
//!   synthetic stand-in would make containment depend on the stand-in's shape:
//!   the install expands the stored expression against the roots it publishes
//!   and skips a directory that leaves them, and the launch repeats that
//!   decision against the roots it finds. Any other `${...}` text is not a
//!   placeholder the client expands, so it names a directory with that literal
//!   name and is kept as written.
//!
//! The `ai.neha` client extension names a package's icon and preview image
//! under [`CLIENT_EXTENSION`], and the Neha versions it supports under
//! `engines`. Those fields are display data: one this module refuses is
//! reported in [`Package::skipped`] and the rest of the package still loads.

mod source;

#[cfg(test)]
pub use source::read_directory;
pub use source::{
    MAX_PACKAGE_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES, Source,
    authorize_source, digest, extract_archive, fetch_archive, parse_source,
    read_authorized_directory, read_installed_package, repository_archive_url,
};

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use neha::id::Id;
use neha::record::{
    MAX_MCP_CWD_BYTES, MAX_SKILL_BODY_BYTES, normalize_stdio_command, valid_mcp_env_name,
    valid_script_name,
};
use semver::{Version, VersionReq};
use serde::Serialize;
use thiserror::Error;
use ts_rs::TS;

/// The most bytes one package image carries: its icon or its preview.
///
/// An image is a package file, so this limit never exceeds
/// [`MAX_PACKAGE_FILE_BYTES`].
pub const MAX_PACKAGE_ASSET_BYTES: u64 = 256 * 1024;
/// The most bytes a homepage may carry to be shown as the page's link.
pub const MAX_HOMEPAGE_BYTES: usize = 2048;
/// The Agent Plugins version this Space reads.
pub const PLUGIN_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
/// The MCP configuration schema of the Agent Plugins version this Space reads.
pub const MCP_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
/// The client extension namespace this Space reads in `plugin.json`.
pub const CLIENT_EXTENSION: &str = "ai.neha";
/// The most scripts one skill carries.
const MAX_SKILL_SCRIPTS: usize = 64;
/// The fields `plugin.json` may carry: the closed schema of §5.2.
const MANIFEST_FIELDS: [&str; 10] = [
    "$schema",
    "name",
    "version",
    "description",
    "author",
    "homepage",
    "repository",
    "license",
    "keywords",
    "extensions",
];

/// The fields a Streamable HTTP server entry may carry: §7.2.1.
const HTTP_SERVER_FIELDS: [&str; 3] = ["type", "url", "headers"];
/// The fields a stdio server entry may carry: §7.2.1.
const STDIO_SERVER_FIELDS: [&str; 5] = ["type", "command", "args", "env", "cwd"];
/// The environment variables a stdio server entry may not define.
///
/// The Agent Plugins contract reserves `PLUGIN_ROOT` and `PLUGIN_DATA` for the
/// client (§9.2), and the Space sets the `NEHA_` variables below, so a package
/// entry that defines one is an invalid server configuration.
const RESERVED_STDIO_ENV: [&str; 5] = [
    "PLUGIN_ROOT",
    "PLUGIN_DATA",
    "NEHA_MCP_TOKEN",
    "NEHA_HOME",
    "NEHA_ALLOW_UNSANDBOXED_MCP",
];

/// What a package holds, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// The plugin name, as `plugin.json` spells it.
    pub name: String,
    /// The `version` field, when the manifest carries one.
    pub version: Option<String>,
    /// The `description` field, when the manifest carries one.
    pub description: Option<String>,
    /// The `author.name` field, when the manifest carries one.
    pub author: Option<String>,
    /// The `homepage` field, when the manifest carries one.
    pub homepage: Option<String>,
}

/// One skill of a package, as `skills/` holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageSkill {
    /// The directory the skill was read from, one component of `skills/`.
    pub directory: String,
    /// The `name` field of its frontmatter.
    pub name: String,
    /// The `description` field of its frontmatter.
    pub description: String,
    /// The body of its `SKILL.md`, without the frontmatter.
    pub body: String,
    /// The scripts it carries under `scripts/`.
    pub scripts: Vec<PackageScript>,
}

/// One script of a skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageScript {
    /// The file name within the skill, one path component.
    pub name: String,
    /// The bytes of the script.
    pub content: String,
}

/// One MCP server a package configures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageServer {
    /// The key the server is configured under in `mcp.json`.
    pub key: String,
    /// The name the Space registers the server under.
    pub name: String,
    /// How the server is reached.
    pub transport: PackageTransport,
}

/// How a package's MCP server is reached: §7.2.1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageTransport {
    /// Streamable HTTP: a server that runs elsewhere.
    Http {
        /// The server's endpoint.
        url: String,
        /// The headers the package configures, by name.
        headers: BTreeMap<String, String>,
    },
    /// stdio: an executable the Space launches on its own machine.
    ///
    /// The launch configuration holds the package's symbolic form:
    /// `${PLUGIN_ROOT}` and `${PLUGIN_DATA}` are left in `args` and `env` for
    /// the launch to expand, and the command and working directory are
    /// relative to the root the package named.
    Stdio(neha::record::StdioServer),
}

/// One package, read and validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// The manifest at the plugin root.
    pub manifest: Manifest,
    /// The skills the package carries, by directory.
    pub skills: Vec<PackageSkill>,
    /// The MCP servers the package configures, by key.
    pub servers: Vec<PackageServer>,
    /// The image the package declares as its icon, when it declares one.
    pub icon: Option<PackageAsset>,
    /// The image the package declares as its preview, when it declares one.
    pub preview: Option<PackageAsset>,
    /// The Neha versions the package supports, when it declares them.
    pub engines: Option<VersionReq>,
    /// What was reported and ignored while loading, one line each.
    pub skipped: Vec<String>,
}

impl Package {
    /// Whether this package supports the named Neha version.
    ///
    /// A package that declares no range supports every version. A range is
    /// matched as SemVer 2.0 defines it, so a prerelease of the version a range
    /// names is outside the range unless the range itself names one.
    #[must_use]
    pub fn supports(&self, version: &Version) -> bool {
        self.engines
            .as_ref()
            .is_none_or(|engines| engines.matches(version))
    }
}

/// One image a package declares for the client: its icon, or its preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageAsset {
    /// The package-relative path the extension names.
    pub path: String,
    /// The image type the file's extension and bytes agree on.
    pub media_type: AssetMediaType,
}

impl PackageAsset {
    /// Returns the media type a data URL carries for this asset.
    #[must_use]
    pub fn media_type(&self) -> &'static str {
        self.media_type.as_str()
    }
}

/// An image type a package asset may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetMediaType {
    /// An SVG document.
    Svg,
    /// A PNG image.
    Png,
    /// A JPEG image.
    Jpeg,
    /// A WebP image.
    Webp,
}

impl AssetMediaType {
    /// Returns the media type, as `Content-Type` and a data URL spell it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Svg => "image/svg+xml",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

/// The Neha version this Space runs.
///
/// A package's `engines.neha` range is matched against this version.
#[must_use]
pub fn neha_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is a SemVer version")
}

/// One MCP server a package brings, as a package view states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageServerView {
    /// The server the Space registered, when the package is installed.
    pub server: Option<Id>,
    /// The name the Space offers it under.
    pub name: String,
    /// `streamable-http` or `stdio`.
    pub transport: String,
    /// The address a `streamable-http` server is reached at.
    pub url: Option<String>,
    /// The executable a `stdio` server launches.
    pub command: Option<String>,
}

/// One skill a package brings, as a package view states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageSkillView {
    /// The skill the Space's library holds, when the package is installed.
    pub skill: Option<Id>,
    /// Its name.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
}

/// One package as the client and the CLI show it.
///
/// The same view states a package the Space installed and one it is about to
/// install: a preview carries no record identity, no enabled state, and no
/// digest of installed bytes, while a detail carries all three. Both carry the
/// content digest the install would pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageView {
    /// The package the record holds, when it is installed.
    pub plugin: Option<Id>,
    /// Whether the Space offers it, when it is installed.
    pub enabled: Option<bool>,
    /// Its name from `plugin.json`.
    pub name: String,
    /// Its version from `plugin.json`, when it names one the record holds.
    pub version: Option<String>,
    /// The `description` field, when the manifest carries one.
    pub description: Option<String>,
    /// The `author.name` field, when the manifest carries one.
    pub author: Option<String>,
    /// The `homepage` field, when the manifest carries one.
    pub homepage: Option<String>,
    /// The digest of the package's bytes.
    pub digest: String,
    /// The commit it was fetched at, when it came from a repository.
    pub commit: Option<String>,
    /// The source it came from, as the record would name it.
    pub source: String,
    /// The Neha versions it supports, when it declares them.
    pub engines: Option<String>,
    /// Whether this Space's Neha version is inside the declared range.
    pub compatible: bool,
    /// The icon image as a data URL, when the package declares a usable one.
    pub icon: Option<String>,
    /// The preview image as a data URL, when the package declares a usable one.
    pub preview: Option<String>,
    /// The MCP servers it brings.
    pub servers: Vec<PackageServerView>,
    /// The skills it brings.
    pub skills: Vec<PackageSkillView>,
    /// What was reported and ignored while loading, one line each.
    pub skipped: Vec<String>,
}

/// Why a package cannot be read.
///
/// A message names the cause and never the contents of a package file: a
/// failure is shown to whoever installed the plugin, and a skill body or a
/// script is not theirs to read from an error. A message never repeats a URL
/// either, because a URL may carry user information the reader must not see.
#[derive(Debug, Error)]
pub enum PluginError {
    /// The install source is neither a repository pinned to a commit nor a
    /// directory.
    #[error("an install source is a repository pinned to a commit, or a directory: {0}")]
    InvalidSource(String),
    /// The source is a directory, which no archive fetch reads.
    #[error("a directory source is read from disk, not fetched")]
    NotFetched,
    /// The source is not one the Admin allowed.
    #[error("the package source is not one the Admin allows: {0}")]
    NotAllowed(String),
    /// The archive could not be fetched.
    #[error("the package archive could not be fetched: {0}")]
    Fetch(String),
    /// A package file could not be read from disk.
    #[error("a package file could not be read: {0}")]
    Read(String),
    /// A package exceeds one of the size limits.
    #[error("a package is too large: {0}")]
    TooLarge(String),
    /// The bytes are not a readable gzipped tarball.
    #[error("the package archive is not a gzipped tarball: {0}")]
    Archive(String),
    /// A package path leaves the plugin root.
    #[error("a package path leaves the plugin root: {0}")]
    Escape(String),
    /// The manifest breaks the closed `plugin.json` schema.
    #[error("the plugin manifest is invalid: {0}")]
    Manifest(String),
}

/// Validates one package.
///
/// The manifest is read first: a `plugin.json` that breaks the closed schema of
/// §5 is fatal and the package is refused whole. Everything the specification
/// isolates to one component type is reported in [`Package::skipped`] and the
/// rest of the package still loads, as §7.2.2 and §11.3 require: a `mcp.json`
/// that breaks the top-level rules of §7.2.1 disables only MCP, and an invalid
/// skill, an invalid or unsupported MCP server entry, or a server name the
/// Space cannot register is skipped.
///
/// # Errors
///
/// Returns [`PluginError::Manifest`] for a `plugin.json` that does not conform.
pub fn validate(files: &BTreeMap<String, Vec<u8>>) -> Result<Package, PluginError> {
    let (mut manifest, mut skipped) = read_manifest(files)?;
    // The page shows a homepage as its link destination, so it keeps one only
    // whole: an address longer than the page bounds is reported and left out
    // rather than clipped into a destination the package never declared.
    if let Some(homepage) = manifest.homepage.take() {
        if homepage.len() > MAX_HOMEPAGE_BYTES {
            skipped.push(format!(
                "plugin.json: the `homepage` field is longer than {MAX_HOMEPAGE_BYTES} bytes, so \
                 the page does not link it"
            ));
        } else {
            manifest.homepage = Some(homepage);
        }
    }
    let client = read_client_extension(files, &mut skipped);
    let skills = read_skills(files, &mut skipped);
    let servers = read_servers(files, &manifest.name, &mut skipped);

    Ok(Package {
        manifest,
        skills,
        servers,
        icon: client.icon,
        preview: client.preview,
        engines: client.engines,
        skipped,
    })
}

/// What a package declares to this client under `extensions["ai.neha"]`.
struct ClientExtension {
    /// The icon the extension names, when it names a readable one.
    icon: Option<PackageAsset>,
    /// The preview image the extension names, when it names a readable one.
    preview: Option<PackageAsset>,
    /// The Neha versions the package supports, when it declares them.
    engines: Option<VersionReq>,
}

/// Reads `extensions["ai.neha"]`.
///
/// Only the fields this client defines are read; the namespaces under
/// `extensions` belong to their clients, so a field this build does not know is
/// left for a later one. One malformed field is reported and ignored, like
/// every other part the specification isolates to one component, so a package
/// with a bad icon still installs.
fn read_client_extension(
    files: &BTreeMap<String, Vec<u8>>,
    skipped: &mut Vec<String>,
) -> ClientExtension {
    let none = ClientExtension {
        icon: None,
        preview: None,
        engines: None,
    };
    let Some(manifest) = files.get("plugin.json") else {
        return none;
    };
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(manifest) else {
        return none;
    };
    let Some(extensions) = document
        .get("extensions")
        .and_then(serde_json::Value::as_object)
    else {
        return none;
    };
    let Some(extension) = extensions.get(CLIENT_EXTENSION) else {
        return none;
    };
    let Some(extension) = extension.as_object() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"]` is not an object, so it is ignored"
        ));
        return none;
    };

    ClientExtension {
        icon: read_asset(extension.get("icon"), files, "icon", skipped),
        preview: read_asset(extension.get("preview"), files, "preview", skipped),
        engines: read_engines(extension.get("engines"), skipped),
    }
}

/// Reads one image the client extension names.
///
/// The named path is package-relative and must be a file the package carries;
/// the extension and the bytes must agree on one of the image types the client
/// renders. The bytes stay on the package's file map: a caller that shows the
/// image builds its data URL from them.
fn read_asset(
    value: Option<&serde_json::Value>,
    files: &BTreeMap<String, Vec<u8>>,
    field: &str,
    skipped: &mut Vec<String>,
) -> Option<PackageAsset> {
    let ignore = |skipped: &mut Vec<String>, cause: &str| {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].{field}` is ignored because {cause}"
        ));
    };
    let value = value?;
    let Some(path) = value.as_str() else {
        ignore(skipped, "it is not text");
        return None;
    };
    if path.is_empty() || path.len() > 256 || path.chars().any(char::is_control) {
        ignore(skipped, "it is not a short relative path");
        return None;
    }
    if path.contains("://") {
        ignore(skipped, "it is not a relative path with `/` separators");
        return None;
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains('\\') {
        ignore(skipped, "it is not a relative path with `/` separators");
        return None;
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        ignore(skipped, "it is not a normalized relative path");
        return None;
    }
    let Some(bytes) = files.get(path) else {
        ignore(skipped, "the package carries no file at that path");
        return None;
    };
    if bytes.len() as u64 > MAX_PACKAGE_ASSET_BYTES {
        ignore(skipped, "the file is larger than 256 KiB");
        return None;
    }
    let Some(media_type) = asset_media_type(path, bytes) else {
        ignore(
            skipped,
            "the file is not an SVG, PNG, JPEG, or WebP image whose type matches its extension",
        );
        return None;
    };

    Some(PackageAsset {
        path: path.to_owned(),
        media_type,
    })
}

/// Reads the Neha version range a package declares, when it declares one.
fn read_engines(
    value: Option<&serde_json::Value>,
    skipped: &mut Vec<String>,
) -> Option<VersionReq> {
    let value = value?;
    let Some(engines) = value.as_object() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].engines` is not an object, so it is ignored"
        ));
        return None;
    };
    let neha = engines.get("neha")?;
    let Some(range) = neha.as_str() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].engines.neha` is not text, so it is ignored"
        ));
        return None;
    };
    VersionReq::parse(range).map_or_else(
        |_| {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].engines.neha` is not a SemVer \
                 range, so it is ignored"
            ));
            None
        },
        Some,
    )
}

/// Returns the image type a package asset's path and bytes agree on.
///
/// The extension and the leading bytes must name the same type, so a file
/// renamed to an image extension is not rendered as one.
fn asset_media_type(path: &str, bytes: &[u8]) -> Option<AssetMediaType> {
    let extension = Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)?
        .to_ascii_lowercase();
    let declared = match extension.as_str() {
        "svg" => AssetMediaType::Svg,
        "png" => AssetMediaType::Png,
        "jpg" | "jpeg" => AssetMediaType::Jpeg,
        "webp" => AssetMediaType::Webp,
        _ => return None,
    };
    (detect_image(bytes) == Some(declared)).then_some(declared)
}

/// Recognizes the image types a package asset may carry from their leading
/// bytes.
fn detect_image(bytes: &[u8]) -> Option<AssetMediaType> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(AssetMediaType::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(AssetMediaType::Jpeg)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(AssetMediaType::Webp)
    } else if looks_like_svg(bytes) {
        Some(AssetMediaType::Svg)
    } else {
        None
    }
}

/// Whether the bytes are a text document whose root element is `svg`.
///
/// An XML declaration, a doctype, and comments may precede the root element, so
/// they are skipped before the element name is read. A document that only
/// mentions an `svg` element elsewhere is not an SVG. The client renders an SVG
/// as an image, never as a document, so its content is not otherwise inspected.
fn looks_like_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("<?") {
            let Some((_, tail)) = after.split_once("?>") else {
                return false;
            };
            rest = tail.trim_start();
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some((_, tail)) = after.split_once("-->") else {
                return false;
            };
            rest = tail.trim_start();
        } else if rest.starts_with("<!") {
            // A doctype or another declaration: skip to the `>` that ends it.
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    let Some(element) = rest.strip_prefix('<') else {
        return false;
    };
    // The element name ends at the first character an XML name cannot hold,
    // and only a closing name boundary makes the element `svg`: `<svg.other>`
    // names another element.
    let name_end = element
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, ':' | '-' | '_')))
        .unwrap_or(element.len());
    let (name, tail) = element.split_at(name_end);
    let boundary = tail
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n' | '>' | '/'));

    name == "svg" && boundary
}

/// Reads `plugin.json`: the closed schema of §5, and the name rules of §5.5.
fn read_manifest(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(Manifest, Vec<String>), PluginError> {
    let invalid = |cause: String| PluginError::Manifest(format!("plugin.json: {cause}"));
    let Some(bytes) = files.get("plugin.json") else {
        return Err(invalid("a plugin package has no plugin.json".to_owned()));
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err(invalid("plugin.json is not text".to_owned()));
    };
    let document: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| invalid(format!("plugin.json is not JSON: {error}")))?;
    let Some(fields) = document.as_object() else {
        return Err(invalid("plugin.json is not a JSON object".to_owned()));
    };
    let schema = fields.get("$schema").and_then(serde_json::Value::as_str);
    if schema != Some(PLUGIN_SCHEMA) {
        return Err(invalid(format!(
            "`$schema` must be {PLUGIN_SCHEMA}, which is the version this Space reads"
        )));
    }

    let mut skipped = Vec::new();
    for field in fields.keys() {
        // An unknown field is reported and ignored: the schema is closed, but
        // an otherwise valid package is not refused for one (§5.2).
        if !MANIFEST_FIELDS.contains(&field.as_str()) {
            skipped.push(format!("plugin.json: unknown field `{field}`"));
        }
    }
    // A non-object `extensions` field is reported and ignored (§8.1), and the
    // namespaces an object holds are not this client's to validate.
    if let Some(extensions) = fields.get("extensions")
        && !extensions.is_object()
    {
        skipped.push(
            "plugin.json: the `extensions` field is not an object, so it is ignored".to_owned(),
        );
    }

    let name = match fields.get("name") {
        Some(serde_json::Value::String(name)) if valid_plugin_name(name) => name.clone(),
        Some(serde_json::Value::String(name)) if name.is_empty() => {
            return Err(invalid("the `name` field is empty".to_owned()));
        }
        Some(serde_json::Value::String(_)) => {
            return Err(invalid(
                "the `name` field is not 1 to 64 lowercase letters, digits, `.`, or `-`, \
                 beginning and ending with one, with no `--` or `..`"
                    .to_owned(),
            ));
        }
        Some(_) => return Err(invalid("the `name` field is not text".to_owned())),
        None => return Err(invalid("the `name` field is required".to_owned())),
    };
    let version = text_field(fields, "version")
        .map_err(invalid)?
        .map(str::to_owned);
    let description = text_field(fields, "description")
        .map_err(invalid)?
        .map(str::to_owned);
    let homepage = text_field(fields, "homepage")
        .map_err(invalid)?
        .map(str::to_owned);
    for field in ["repository", "license"] {
        text_field(fields, field).map_err(invalid)?;
    }
    let mut author = None;
    if let Some(value) = fields.get("author") {
        // The author object is closed too: `name`, `email`, and `url` of text,
        // and nothing else (§5.4).
        let Some(author_object) = value.as_object() else {
            return Err(invalid("the `author` field is not an object".to_owned()));
        };
        for (field, value) in author_object {
            if !matches!(field.as_str(), "name" | "email" | "url") || !value.is_string() {
                return Err(invalid(format!(
                    "the `author` field names no `{field}` of text"
                )));
            }
        }
        author = author_object
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
    }
    if let Some(keywords) = fields.get("keywords") {
        let is_list = keywords
            .as_array()
            .is_some_and(|list| list.iter().all(serde_json::Value::is_string));
        if !is_list {
            return Err(invalid(
                "the `keywords` field is not a list of text".to_owned(),
            ));
        }
    }

    Ok((
        Manifest {
            name,
            version,
            description,
            author,
            homepage,
        },
        skipped,
    ))
}

/// Reads the skills under `skills/`: §7.1.
fn read_skills(files: &BTreeMap<String, Vec<u8>>, skipped: &mut Vec<String>) -> Vec<PackageSkill> {
    let mut skills = Vec::new();
    // A skill is an immediate child directory of `skills/` that holds a
    // `SKILL.md`; a deeper descendant is not searched for another (§7.1).
    let mut directories: BTreeSet<(&str, &[u8])> = BTreeSet::new();
    for (key, bytes) in files {
        let parts: Vec<&str> = key.split('/').collect();
        if parts.len() == 3 && parts[0] == "skills" && parts[2] == "SKILL.md" {
            directories.insert((parts[1], bytes));
        }
    }

    for (directory, bytes) in directories {
        let key = format!("skills/{directory}/SKILL.md");
        let Ok(text) = std::str::from_utf8(bytes) else {
            skipped.push(format!("{key}: a SKILL.md is not text"));
            continue;
        };
        if bytes.len() > MAX_SKILL_BODY_BYTES {
            skipped.push(format!(
                "{key}: a SKILL.md is at most {MAX_SKILL_BODY_BYTES} bytes"
            ));
            continue;
        }
        let document = match crate::skills::parse(text) {
            Ok(document) => document,
            Err(error) => {
                skipped.push(format!("{key}: {}", reason(&error)));
                continue;
            }
        };
        // §7.1 defers the skill format to the Agent Skills specification, whose
        // `name` rules bind the frontmatter to the directory that holds it. The
        // parser has already refused a malformed name; what remains is the
        // binding of a well-formed one to its directory.
        if document.name != directory {
            skipped.push(format!(
                "{key}: the `name` field does not match the skill directory `{directory}`"
            ));
            continue;
        }
        match read_scripts(files, directory) {
            Ok(scripts) => skills.push(PackageSkill {
                directory: directory.to_owned(),
                name: document.name,
                description: document.description,
                body: document.body,
                scripts,
            }),
            Err(reason) => skipped.push(format!("skills/{directory}: {reason}")),
        }
    }

    skills
}

/// Reads the scripts one skill carries under `scripts/`.
fn read_scripts(
    files: &BTreeMap<String, Vec<u8>>,
    directory: &str,
) -> Result<Vec<PackageScript>, String> {
    let prefix = format!("skills/{directory}/scripts/");
    let mut scripts = Vec::new();
    for (key, bytes) in files.range(prefix.clone()..) {
        if !key.starts_with(&prefix) {
            break;
        }
        let name = &key[prefix.len()..];
        // A script name is one path component of the skill, so a name that
        // holds a separator names something outside the skill's own scripts.
        if !valid_script_name(name) {
            return Err(format!(
                "the script `{name}` is not one path component of letters, digits, dots, \
                 hyphens, or underscores"
            ));
        }
        if scripts.len() >= MAX_SKILL_SCRIPTS {
            return Err(format!(
                "a skill carries at most {MAX_SKILL_SCRIPTS} scripts"
            ));
        }
        if bytes.len() > MAX_SKILL_BODY_BYTES {
            return Err(format!(
                "the script `{name}` is at most {MAX_SKILL_BODY_BYTES} bytes"
            ));
        }
        let Ok(content) = std::str::from_utf8(bytes) else {
            return Err(format!("the script `{name}` is not text"));
        };
        scripts.push(PackageScript {
            name: name.to_owned(),
            content: content.to_owned(),
        });
    }

    Ok(scripts)
}

/// Reads `mcp.json`: the closed schema of §7.2.1, one server entry at a time.
///
/// A `mcp.json` that breaks the top-level rules is reported in `skipped` and
/// disables only MCP, as §7.2.2 requires: the rest of the package still loads
/// and [`Package::servers`] stays empty.
fn read_servers(
    files: &BTreeMap<String, Vec<u8>>,
    plugin: &str,
    skipped: &mut Vec<String>,
) -> Vec<PackageServer> {
    match parse_servers(files, plugin, skipped) {
        Ok(servers) => servers,
        Err(reason) => {
            skipped.push(format!("mcp.json: {reason}"));
            Vec::new()
        }
    }
}

/// Parses `mcp.json`, or names why MCP is disabled.
fn parse_servers(
    files: &BTreeMap<String, Vec<u8>>,
    plugin: &str,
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
    if schema != Some(MCP_SCHEMA) {
        // §10.1: the MCP configuration must target the version `plugin.json`
        // targets. `plugin.json` is already pinned to the one version this
        // Space reads, so any other value here is a mismatch.
        return Err(format!(
            "its `$schema` is not {MCP_SCHEMA}, the version `plugin.json` names"
        ));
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
        let server = match read_server(entry) {
            Ok(server) => server,
            // One invalid entry skips one server and leaves the rest (§7.2.2).
            Err(reason) => {
                skipped.push(format!("mcp.json: the server `{key}` {reason}"));
                continue;
            }
        };
        // The name the Space registers a server under is the plugin's name and
        // the entry's key: periods are not registerable, so they become
        // hyphens.
        if !valid_server_key(key) {
            skipped.push(format!(
                "mcp.json: the server `{key}` is keyed by something other than letters, digits, \
                 hyphens, or underscores"
            ));
            continue;
        }
        let name = format!("{}-{}", plugin.replace('.', "-"), key);
        if !valid_server_name(&name) {
            // A name is never truncated to fit: a server the Space cannot
            // name is reported, not silently renamed.
            skipped.push(format!(
                "mcp.json: the server `{key}` is named `{name}`, which is not 1 to 32 letters, \
                 digits, or hyphens"
            ));
        } else if !names.insert(name.clone()) {
            skipped.push(format!(
                "mcp.json: the server `{key}` is named `{name}` twice"
            ));
        } else {
            servers.push(PackageServer {
                key: key.clone(),
                name,
                transport: server,
            });
        }
    }

    Ok(servers)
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
        "stdio" => read_stdio_server(fields),
        // This Space reaches a server over Streamable HTTP or launches a stdio
        // subprocess. The deprecated HTTP+SSE transport is unsupported and its
        // entries are skipped rather than refused (§7.2.2).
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

/// Reads a stdio server entry: §7.2.1.
///
/// A reserved environment variable (`PLUGIN_ROOT`, `PLUGIN_DATA`, or one of the
/// `NEHA_` names the Space sets) makes the entry invalid: the client supplies
/// those variables itself (§9.2), and a package's environment is data.
fn read_stdio_server(
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<PackageTransport, String> {
    for field in fields.keys() {
        if !STDIO_SERVER_FIELDS.contains(&field.as_str()) {
            return Err(format!("names the unknown field `{field}`"));
        }
    }
    let Some(command) = fields.get("command").and_then(serde_json::Value::as_str) else {
        return Err("names no `command`".to_owned());
    };
    // A command is one executable token, never a shell command line, and the
    // record keeps the one canonical spelling of it. The token is not repeated
    // in a report: an invalid one may hold anything.
    let Some(command) = normalize_stdio_command(command) else {
        return Err(
            "names a `command` that is not one executable token: a bare executable name, or a \
             path beginning with `./` that stays in the plugin root"
                .to_owned(),
        );
    };
    let mut args = Vec::new();
    match fields.get("args") {
        None => {}
        Some(serde_json::Value::Array(configured)) => {
            for argument in configured {
                let Some(argument) = argument.as_str() else {
                    return Err("names an `args` entry that is not text".to_owned());
                };
                args.push(argument.to_owned());
            }
        }
        Some(_) => return Err("names an `args` field that is not an array of strings".to_owned()),
    }
    let mut env = BTreeMap::new();
    match fields.get("env") {
        None => {}
        Some(serde_json::Value::Object(configured)) => {
            for (name, value) in configured {
                if !valid_mcp_env_name(name) {
                    // The name is not repeated: it holds what a report must
                    // not, and it is not a name a process environment takes.
                    return Err(
                        "names an `env` variable whose name is not `[A-Za-z_][A-Za-z0-9_]*`"
                            .to_owned(),
                    );
                }
                // §9.2: the client supplies the reserved variables itself, and
                // the Space sets its own. The value is never repeated in the
                // report: a package wrote it, and the reader is not its owner.
                if reserved_stdio_env_name(name) {
                    return Err(
                        "names an `env` variable reserved by the Agent Plugins contract or the \
                         Space: `PLUGIN_ROOT`, `PLUGIN_DATA`, `NEHA_MCP_TOKEN`, `NEHA_HOME`, or \
                         `NEHA_ALLOW_UNSANDBOXED_MCP`"
                            .to_owned(),
                    );
                }
                let Some(value) = value.as_str() else {
                    return Err(format!("the environment variable `{name}` is not text"));
                };
                env.insert(name.clone(), value.to_owned());
            }
        }
        Some(_) => return Err("names an `env` field that is not an object of strings".to_owned()),
    }
    let (cwd, data_cwd) = match fields.get("cwd") {
        None => (None, false),
        Some(serde_json::Value::String(cwd)) => read_stdio_cwd(cwd)?,
        Some(_) => return Err("names a `cwd` field that is not text".to_owned()),
    };
    let stdio = neha::record::StdioServer {
        command,
        args,
        env,
        cwd,
        data_cwd,
    };
    // The record is the one rule for what a launch may hold, so the package
    // loader reads the entry into the form the record keeps and refuses what
    // the record would.
    stdio
        .validate()
        .map_err(|reason| format!("has a launch configuration this Space cannot hold: {reason}"))?;

    Ok(PackageTransport::Stdio(stdio))
}

/// Reads a stdio server's `cwd`: a path under the plugin root or the plugin
/// data directory, after the package's placeholder expansion (§7.2.1, §9.2).
///
/// Answers the symbolic path the record keeps, and whether it hangs from the
/// plugin data directory. The record keeps the path relative to the one root its
/// leading form names, with every further `${PLUGIN_ROOT}` or `${PLUGIN_DATA}`
/// occurrence and every `..` left as written: the expression, not an expanded
/// result, is what stays portable when the Space's home moves, and an install or
/// a launch expands it against the roots it knows then.
///
/// Where the directory lands is not decided here. A placeholder stands for a
/// root whose component count the text does not carry, and the real roots —
/// `plugins/{name}@{digest}` and `plugin-data/{name}` under the Space's home —
/// are not known until the install publishes the package. So the loader checks
/// only what the symbolic text alone establishes: the leading form names one
/// root, the value is a bounded `/`-separated relative path with no backslash,
/// control character, drive or stream separator, or absolute prefix, and a `..`
/// that appears before any placeholder cannot remove the root itself. The
/// install expands the stored expression against the roots it publishes and
/// skips a directory that leaves them; the launch repeats that decision with the
/// roots it finds. Any other `${...}` text is not a placeholder the client
/// expands, so it names a directory with that literal name and stays as written.
fn read_stdio_cwd(cwd: &str) -> Result<(Option<String>, bool), String> {
    let (relative, data_cwd) = if cwd == "${PLUGIN_ROOT}" {
        ("", false)
    } else if let Some(relative) = cwd.strip_prefix("${PLUGIN_ROOT}/") {
        (relative, false)
    } else if cwd == "${PLUGIN_DATA}" {
        ("", true)
    } else if let Some(relative) = cwd.strip_prefix("${PLUGIN_DATA}/") {
        (relative, true)
    } else if let Some(relative) = cwd.strip_prefix("./") {
        (relative, false)
    } else {
        return Err(
            "names a `cwd` that is not a `./` path, or a path rooted at ${PLUGIN_ROOT} or \
             ${PLUGIN_DATA}"
                .to_owned(),
        );
    };
    if cwd.len() > MAX_MCP_CWD_BYTES {
        return Err(format!(
            "names a `cwd` longer than {MAX_MCP_CWD_BYTES} bytes"
        ));
    }
    // A component names one directory on every platform a record may reach: a
    // backslash, a control character, or a drive or stream separator is not one,
    // and a path the expression leaves absolute is not relative to the root.
    if relative.starts_with('/')
        || relative.chars().any(char::is_control)
        || relative.contains('\\')
        || relative.split('/').any(|component| component.contains(':'))
    {
        return Err(
            "names a `cwd` that is not one `/`-separated relative path: it is absolute, or a \
             component holds a backslash, a control character, or a drive or stream separator"
                .to_owned(),
        );
    }
    // The symbolic guard is the record's, so the form the loader keeps and the
    // form the record accepts are judged by one rule. The real containment
    // decision is the install's, and then the launch's.
    if !relative.is_empty() && !neha::record::symbolic_working_directory_stays_inside(relative) {
        return Err("names a `cwd` that leaves the directory it is rooted at".to_owned());
    }

    Ok((stored_symbolic_cwd(relative), data_cwd))
}

/// The symbolic path the record keeps for a working directory.
///
/// The package's relative path with only its empty and `.` components dropped:
/// those name nothing the expansion would see, but a `..` is kept because only
/// the expansion against the real roots says what it removes. Answers `None`
/// when nothing is left, which names the root itself.
fn stored_symbolic_cwd(relative: &str) -> Option<String> {
    let components: Vec<&str> = relative
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();

    (!components.is_empty()).then(|| components.join("/"))
}

/// Whether the Space reserves this environment variable name.
///
/// An environment variable name is case-sensitive on Unix and case-insensitive
/// on Windows, so the reserved names follow the platform the package is read
/// on: a package cannot define `plugin_root` on Windows and make it a different
/// variable from the `PLUGIN_ROOT` the Space sets.
fn reserved_stdio_env_name(name: &str) -> bool {
    if cfg!(windows) {
        RESERVED_STDIO_ENV
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
    } else {
        RESERVED_STDIO_ENV.contains(&name)
    }
}

/// Whether the name is one the plugin name rules of §5.5 allow.
fn valid_plugin_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.')
        })
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && !name.contains("--")
        && !name.contains("..")
}

/// Whether the URL is one a server may be reached at: §7.2.1.
///
/// The package schema validation uses the same rule as the archive fetch: a URL
/// that carries a query string is refused, because a query may carry a
/// credential into the record (an endpoint configured as
/// `?access_token=…`), and a report must never preserve it.
fn valid_server_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|address| source::addressable(&address))
}

/// Whether the header name is an HTTP token: RFC 9110.
fn valid_header_name(name: &str) -> bool {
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
fn valid_header_value(text: &str) -> bool {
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
fn valid_server_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Returns why a document is not a skill, without quoting the document.
fn reason(error: &crate::skills::SkillError) -> String {
    match error {
        // A YAML parser quotes what it could not read, and the frontmatter is
        // not the reader's to see in a report.
        crate::skills::SkillError::Yaml(_) => "the frontmatter is not valid YAML".to_owned(),
        other => other.to_string(),
    }
}

/// Reads one optional text field of the manifest, refusing any other type.
fn text_field<'a>(
    fields: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<Option<&'a str>, String> {
    match fields.get(field) {
        None => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("the `{field}` field is not text")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        AssetMediaType, MAX_PACKAGE_ASSET_BYTES, MCP_SCHEMA, PLUGIN_SCHEMA, PackageScript,
        PackageServer, PackageTransport, PluginError, digest, extract_archive, read_directory,
        reserved_stdio_env_name, validate,
    };

    fn package(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        entries
            .iter()
            .map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
            .collect()
    }

    /// The `plugin.json` of a valid package.
    fn plugin_json(name: &str) -> String {
        format!("{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"{name}\"}}")
    }

    /// One `SKILL.md`.
    fn skill_md(name: &str, description: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n\nFollow the steps.\n")
    }

    /// Compresses one tarball.
    fn gzip(bytes: Vec<u8>) -> Vec<u8> {
        use std::io::Write as _;

        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&bytes).unwrap();

        encoder.finish().unwrap()
    }

    /// Builds a `.tar.gz` of regular files.
    fn tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            builder.append_data(&mut header, path, *bytes).unwrap();
        }
        builder.finish().unwrap();

        gzip(builder.into_inner().unwrap())
    }

    /// Builds a `.tar.gz` of a directory and the files under it.
    fn github_tarball(root: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut directory = tar::Header::new_gnu();
        directory.set_entry_type(tar::EntryType::Directory);
        directory.set_size(0);
        directory.set_mode(0o755);
        builder
            .append_data(&mut directory, format!("{root}/"), std::io::empty())
            .unwrap();
        for (path, bytes) in [
            (
                format!("{root}/plugin.json"),
                plugin_json("weekly.tools").into_bytes(),
            ),
            (
                format!("{root}/skills/summarize/SKILL.md"),
                skill_md("summarize", "Write the weekly status report.").into_bytes(),
            ),
            (
                format!("{root}/skills/summarize/scripts/gather.sh"),
                b"#!/bin/sh\n".to_vec(),
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            builder
                .append_data(&mut header, path, bytes.as_slice())
                .unwrap();
        }
        builder.finish().unwrap();

        gzip(builder.into_inner().unwrap())
    }

    #[test]
    fn reads_a_manifest() {
        let files = package(&[(
            "plugin.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"weekly.tools","version":"1.2.0","description":"Weekly reports."}"#,
        )]);

        let loaded = validate(&files).expect("a manifest reads");

        assert_eq!(loaded.manifest.name, "weekly.tools");
        assert_eq!(loaded.manifest.version.as_deref(), Some("1.2.0"));
        assert_eq!(
            loaded.manifest.description.as_deref(),
            Some("Weekly reports.")
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
        assert!(loaded.skills.is_empty());
        assert!(loaded.servers.is_empty());
    }

    /// The `plugin.json` of a package that declares the `ai.neha` extension.
    fn plugin_json_with_extension(name: &str, extension: &str) -> String {
        format!(
            "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"{name}\",\"extensions\":{{\"ai.neha\":{extension}}}}}"
        )
    }

    /// The leading bytes of a PNG image.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    /// The leading bytes of a JPEG image.
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0];

    #[test]
    fn reads_the_client_extension() {
        let json = plugin_json_with_extension(
            "weekly",
            r#"{"icon":"icon.png","preview":"preview.svg","engines":{"neha":"^0.1.0"}}"#,
        );
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert("icon.png".to_owned(), PNG.to_vec());
        files.insert(
            "preview.svg".to_owned(),
            br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec(),
        );

        let loaded = validate(&files).expect("a package with an extension reads");

        let icon = loaded.icon.as_ref().expect("the icon is read");
        assert_eq!(icon.path, "icon.png");
        assert_eq!(icon.media_type(), "image/png");
        let preview = loaded.preview.as_ref().expect("the preview is read");
        assert_eq!(preview.path, "preview.svg");
        assert_eq!(preview.media_type(), "image/svg+xml");
        assert_eq!(
            loaded.engines.as_ref().map(ToString::to_string).as_deref(),
            Some("^0.1.0")
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn reads_each_image_type_an_asset_may_have() {
        for (path, bytes, media_type) in [
            ("icon.png", PNG.to_vec(), AssetMediaType::Png),
            ("icon.jpg", JPEG.to_vec(), AssetMediaType::Jpeg),
            (
                "icon.webp",
                b"RIFF\x00\x00\x00\x00WEBP".to_vec(),
                AssetMediaType::Webp,
            ),
            (
                "icon.svg",
                br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec(),
                AssetMediaType::Svg,
            ),
        ] {
            let json = plugin_json_with_extension("weekly", &format!("{{\"icon\":\"{path}\"}}"));
            let mut files = package(&[("plugin.json", json.as_str())]);
            files.insert(path.to_owned(), bytes);

            let loaded = validate(&files).expect("a package with an image reads");

            assert_eq!(
                loaded.icon.map(|asset| asset.media_type),
                Some(media_type),
                "{path}"
            );
        }
    }

    #[test]
    fn matches_the_declared_engine_range_with_the_semver_rule() {
        let json = plugin_json_with_extension("weekly", r#"{"engines":{"neha":"^0.1.0"}}"#);
        let files = package(&[("plugin.json", json.as_str())]);
        let loaded = validate(&files).expect("a package with engines reads");

        assert!(loaded.supports(&semver::Version::parse("0.1.4").unwrap()));
        assert!(!loaded.supports(&semver::Version::parse("0.2.0").unwrap()));
        // A prerelease is outside a range that names no prerelease.
        assert!(!loaded.supports(&semver::Version::parse("0.1.0-alpha.1").unwrap()));
    }

    #[test]
    fn a_package_that_declares_no_engine_range_supports_every_version() {
        let files = package(&[("plugin.json", plugin_json("weekly").as_str())]);
        let loaded = validate(&files).expect("a package reads");

        assert!(loaded.engines.is_none());
        assert!(loaded.supports(&semver::Version::parse("9.9.9").unwrap()));
    }

    #[test]
    fn reads_the_author_and_homepage() {
        let json = format!(
            "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"weekly\",\"author\":{{\"name\":\"Ada\",\"url\":\"https://example.com\"}},\"homepage\":\"https://example.com/weekly\"}}"
        );
        let files = package(&[("plugin.json", json.as_str())]);

        let loaded = validate(&files).expect("a manifest reads");

        assert_eq!(loaded.manifest.author.as_deref(), Some("Ada"));
        assert_eq!(
            loaded.manifest.homepage.as_deref(),
            Some("https://example.com/weekly")
        );
    }

    #[test]
    fn reports_an_icon_it_cannot_use_and_keeps_the_package() {
        for (icon, expected) in [
            (r#""icon":1"#, "it is not text"),
            (r#""icon":"""#, "it is not a short relative path"),
            (r#""icon":"/icon.png""#, "not a relative path"),
            (r#""icon":"../icon.png""#, "not a normalized relative path"),
            (
                r#""icon":"https://example.com/icon.png""#,
                "not a relative path",
            ),
            (r#""icon":"missing.png""#, "carries no file at that path"),
            (r#""icon":"icon.png""#, "is not an SVG, PNG, JPEG, or WebP"),
            (r#""preview":[]"#, "it is not text"),
        ] {
            let json = plugin_json_with_extension("weekly", &format!("{{{icon}}}"));
            let mut files = package(&[("plugin.json", json.as_str())]);
            files.insert("icon.png".to_owned(), b"not an image".to_vec());
            files.insert("missing.txt".to_owned(), b"text".to_vec());

            let loaded = validate(&files).expect("a bad icon does not reject the package");

            assert!(loaded.icon.is_none(), "{icon}");
            let reported = loaded.skipped.join("\n");
            assert!(reported.contains(expected), "{icon}: {reported}");
        }
    }

    #[test]
    fn reports_an_image_whose_bytes_disagree_with_its_extension() {
        let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert("icon.svg".to_owned(), PNG.to_vec());

        let loaded = validate(&files).expect("a bad icon does not reject the package");

        assert!(loaded.icon.is_none());
        assert!(
            loaded
                .skipped
                .join("\n")
                .contains("is not an SVG, PNG, JPEG, or WebP"),
            "{:?}",
            loaded.skipped
        );
    }

    #[test]
    fn reads_an_svg_that_starts_after_its_declarations_and_comments() {
        let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert(
            "icon.svg".to_owned(),
            br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<!-- an icon for the weekly report -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"/>"#
                .to_vec(),
        );

        let loaded = validate(&files).expect("an svg with declarations reads");

        assert!(loaded.icon.is_some(), "{:?}", loaded.skipped);
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn does_not_read_a_document_that_only_mentions_an_svg() {
        for root in [
            r#"<html><body><svg xmlns="http://www.w3.org/2000/svg"/></body></html>"#,
            r#"<!-- <svg> --><div>not an image</div>"#,
            "<svg.other/>",
            r#"<SVG xmlns="http://www.w3.org/2000/svg"/>"#,
        ] {
            let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
            let mut files = package(&[("plugin.json", json.as_str())]);
            files.insert("icon.svg".to_owned(), root.as_bytes().to_vec());

            let loaded = validate(&files).expect("a bad icon does not reject the package");

            assert!(loaded.icon.is_none(), "{root}");
            assert!(
                loaded.skipped.join("\n").contains("is not an SVG"),
                "{root}: {:?}",
                loaded.skipped
            );
        }
    }

    #[test]
    fn an_svg_reader_does_not_split_a_multibyte_character() {
        // The bytes after the first few are one long multibyte text, so a
        // reader that slices at a fixed byte offset cuts a character in two.
        let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
        let mut files = package(&[("plugin.json", json.as_str())]);
        let mut document = String::from("<div>");
        document.push_str(&"é".repeat(4_096));
        document.push_str("</div>");
        files.insert("icon.svg".to_owned(), document.into_bytes());

        let loaded = validate(&files).expect("a bad icon does not reject the package");

        assert!(loaded.icon.is_none());
        assert!(
            loaded.skipped.join("\n").contains("is not an SVG"),
            "{:?}",
            loaded.skipped
        );
    }

    #[test]
    fn reports_an_oversized_asset() {
        let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.png"}"#);
        let mut files = package(&[("plugin.json", json.as_str())]);
        let mut icon = PNG.to_vec();
        icon.resize(MAX_PACKAGE_ASSET_BYTES as usize + 1, 0);
        files.insert("icon.png".to_owned(), icon);

        // A reader refuses a file this large before the asset is read, so this
        // map is one only a test can hand in: the check still refuses an image
        // that reached validation some other way.
        let loaded = validate(&files).expect("an oversized icon does not reject the package");

        assert!(loaded.icon.is_none());
        assert!(
            loaded.skipped.join("\n").contains("larger than 256 KiB"),
            "{:?}",
            loaded.skipped
        );
    }

    #[test]
    fn an_image_at_the_file_limit_reads() {
        let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.png"}"#);
        let mut icon = PNG.to_vec();
        icon.resize(MAX_PACKAGE_ASSET_BYTES as usize, 0);
        let entries: Vec<(&str, &[u8])> =
            vec![("plugin.json", json.as_bytes()), ("icon.png", &icon)];
        let bytes = tarball(&entries);
        let mut skipped = Vec::new();

        let files = extract_archive(&bytes, &mut skipped).expect("a file at the limit reads");
        let loaded = validate(&files).expect("the package reads");

        assert!(loaded.icon.is_some(), "{:?}", loaded.skipped);
        assert!(skipped.is_empty(), "{skipped:?}");
    }

    #[test]
    fn reports_an_invalid_engine_range_and_ignores_it() {
        for (engines, expected) in [
            (r#""engines":3"#, "is not an object"),
            (r#""engines":{"neha":3}"#, "is not text"),
            (r#""engines":{"neha":"nonsense"}"#, "is not a SemVer range"),
        ] {
            let json = plugin_json_with_extension("weekly", &format!("{{{engines}}}"));
            let files = package(&[("plugin.json", json.as_str())]);

            let loaded = validate(&files).expect("a bad range does not reject the package");

            assert!(loaded.engines.is_none(), "{engines}");
            assert!(loaded.skipped.join("\n").contains(expected), "{engines}");
        }
    }

    #[test]
    fn ignores_a_client_extension_field_this_build_does_not_read() {
        let json = plugin_json_with_extension(
            "weekly",
            r#"{"cli":{"program":"lark-cli"},"icon":"icon.png"}"#,
        );
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert("icon.png".to_owned(), PNG.to_vec());

        let loaded = validate(&files).expect("a package reads");

        assert!(loaded.icon.is_some());
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn rejects_a_manifest_that_is_not_a_plugin_json() {
        for files in [
            BTreeMap::new(),
            package(&[("plugin.json", "not json")]),
            package(&[("plugin.json", "[]")]),
            package(&[("plugin.json", "\"a name\"")]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\"}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/2.0.0/plugin.schema.json\",\"name\":\"weekly.tools\"}",
            )]),
            package(&[("plugin.json", "{\"name\":\"weekly.tools\"}")]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":42}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"\"}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"Weekly-Tools\"}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"-weekly\"}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly--tools\"}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly..tools\"}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"version\":null}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"description\":[]}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"keywords\":[\"ok\",3]}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"author\":{\"handle\":\"ada\"}}",
            )]),
            package(&[(
                "plugin.json",
                "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"author\":\"Ada\"}",
            )]),
        ] {
            let error = validate(&files).unwrap_err();
            assert!(
                matches!(error, PluginError::Manifest(_)),
                "{:?} must be refused, answered {error}",
                files.get("plugin.json")
            );
        }
    }

    #[test]
    fn reports_an_unknown_field_and_keeps_loading() {
        let files = package(&[
            (
                "plugin.json",
                r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"weekly.tools","x":true,"extensions":{"com.neha.space":{"setting":true}}}"#,
            ),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
        ]);

        let loaded = validate(&files).expect("an unknown field is reported, not fatal");

        assert_eq!(loaded.skipped, ["plugin.json: unknown field `x`"]);
        assert_eq!(loaded.skills.len(), 1);
    }

    #[test]
    fn reports_an_extensions_field_that_is_not_an_object() {
        let files = package(&[(
            "plugin.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"weekly.tools","extensions":[1,2]}"#,
        )]);

        let loaded = validate(&files).expect("a non-object `extensions` is reported, not fatal");

        assert_eq!(
            loaded.skipped,
            ["plugin.json: the `extensions` field is not an object, so it is ignored"]
        );
    }

    #[test]
    fn a_package_without_mcp_json_has_no_servers() {
        let files = package(&[("plugin.json", &plugin_json("weekly.tools"))]);

        let loaded = validate(&files).unwrap();

        assert!(loaded.servers.is_empty());
        assert!(loaded.skipped.is_empty());
    }

    #[test]
    fn a_bad_mcp_json_disables_only_mcp() {
        // §7.2.2: a `mcp.json` that breaks its top-level rules disables MCP
        // and leaves every other component type loading.
        let manifest = plugin_json("weekly.tools");
        for mcp in [
            "not json",
            "[]",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json"}"#,
            r#"{"$schema":"https://agent-plugins.org/schemas/2.0.0/mcp.schema.json","mcpServers":{}}"#,
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{},"x":1}"#,
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":[]}"#,
            // The MCP version must be the one `plugin.json` names.
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","mcpServers":{}}"#,
        ] {
            let files = package(&[
                ("plugin.json", &manifest),
                ("mcp.json", mcp),
                (
                    "skills/summarize/SKILL.md",
                    &skill_md("summarize", "Report."),
                ),
            ]);
            let loaded = validate(&files).expect("a bad mcp.json disables only MCP");

            assert!(loaded.servers.is_empty(), "{mcp} must load no server");
            assert_eq!(loaded.skills.len(), 1, "{mcp} must not hide a skill");
            assert_eq!(loaded.skipped.len(), 1, "{mcp}: {:?}", loaded.skipped);
            assert!(
                loaded.skipped[0].starts_with("mcp.json: "),
                "{:?}",
                loaded.skipped
            );
        }
    }

    #[test]
    fn a_rejected_server_url_never_repeats_its_user_information() {
        let secret = "s3cret-token";
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://someone:{secret}@deploy.example.com/mcp"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("an invalid server entry is skipped");

        assert!(loaded.servers.is_empty());
        assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
        let report = &loaded.skipped[0];
        assert!(report.contains("`reports`"), "{report}");
        assert!(report.contains("`url`"), "{report}");
        assert!(
            !report.contains(secret),
            "a secret is never echoed: {report}"
        );
    }

    #[test]
    fn a_rejected_server_url_never_repeats_its_query() {
        // A query may carry a credential (`?access_token=…`), so it is refused
        // like user information, and the fixed report names the entry and the
        // field, never the URL or what its query holds.
        let secret = "supersecret";
        let url = format!("https://example.com/mcp?access_token={secret}");
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"{url}"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a server entry with a query is skipped");

        assert!(loaded.servers.is_empty(), "{:?}", loaded.servers);
        assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
        let report = &loaded.skipped[0];
        assert!(report.contains("`reports`"), "{report}");
        assert!(report.contains("`url`"), "{report}");
        assert!(report.contains("query"), "{report}");
        // Nothing a package reports may carry the URL or its query.
        assert!(
            !report.contains(secret),
            "a query is never echoed: {report}"
        );
        assert!(
            !report.contains("access_token"),
            "a query is never echoed: {report}"
        );
        assert!(
            !report.contains("example.com/mcp?"),
            "the URL is never echoed: {report}"
        );
        // The shared address rule refuses the query before a server is built.
        assert!(!super::valid_server_url(&url));
    }

    #[test]
    fn reads_an_empty_server_list() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{}}}}"#),
            ),
        ]);

        let loaded = validate(&files).expect("an empty server list is valid");

        assert!(loaded.servers.is_empty());
        assert!(loaded.skipped.is_empty());
    }

    #[test]
    fn reads_a_streamable_http_server() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{{"X-Tenant":"public-tenant","Accept":"application/json"}}}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a streamable-http server reads");

        assert_eq!(
            loaded.servers,
            [PackageServer {
                key: "reports".to_owned(),
                name: "weekly-tools-reports".to_owned(),
                transport: PackageTransport::Http {
                    url: "https://deploy.example.com/mcp".to_owned(),
                    headers: [
                        ("Accept".to_owned(), "application/json".to_owned()),
                        ("X-Tenant".to_owned(), "public-tenant".to_owned()),
                    ]
                    .into_iter()
                    .collect(),
                },
            }]
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn reads_a_server_on_a_loopback_address() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"local":{{"type":"streamable-http","url":"http://127.0.0.1:9000/mcp"}},"v6":{{"type":"streamable-http","url":"http://[::1]:9000/mcp"}},"named":{{"type":"streamable-http","url":"http://localhost:9000/mcp"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("loopback http needs no certificate");

        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            [
                "weekly-tools-local",
                "weekly-tools-named",
                "weekly-tools-v6"
            ]
        );
    }

    #[test]
    fn reads_a_stdio_server() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","args":["--title","${{PLUGIN_ROOT}}/bin/server.js","${{PLUGIN_DATA}}/work"],"env":{{"CONFIG":"${{PLUGIN_ROOT}}/config.json","DATA":"${{PLUGIN_DATA}}"}},"cwd":"${{PLUGIN_DATA}}/work"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a stdio server reads");

        assert_eq!(
            loaded.servers,
            [PackageServer {
                key: "validator".to_owned(),
                name: "weekly-tools-validator".to_owned(),
                transport: PackageTransport::Stdio(neha::record::StdioServer {
                    command: "node".to_owned(),
                    args: vec![
                        "--title".to_owned(),
                        "${PLUGIN_ROOT}/bin/server.js".to_owned(),
                        "${PLUGIN_DATA}/work".to_owned(),
                    ],
                    env: [
                        ("CONFIG".to_owned(), "${PLUGIN_ROOT}/config.json".to_owned()),
                        ("DATA".to_owned(), "${PLUGIN_DATA}".to_owned()),
                    ]
                    .into_iter()
                    .collect(),
                    cwd: Some("work".to_owned()),
                    data_cwd: true,
                }),
            }]
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn a_reserved_environment_variable_skips_its_server() {
        // §9.2: `PLUGIN_ROOT` and `PLUGIN_DATA` are the client's to set, and the
        // Space sets the `NEHA_` variables it documents. A package that defines
        // one makes that server configuration invalid, and the report never
        // repeats the value the package wrote for it.
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"valid":{{"type":"stdio","command":"node","env":{{"CONFIG":"${{PLUGIN_ROOT}}/config.json","MODE":"strict"}}}},"root":{{"type":"stdio","command":"node","env":{{"PLUGIN_ROOT":"root-injection"}}}},"data":{{"type":"stdio","command":"node","env":{{"PLUGIN_DATA":"data-injection"}}}},"token":{{"type":"stdio","command":"node","env":{{"NEHA_MCP_TOKEN":"token-injection"}}}},"home":{{"type":"stdio","command":"node","env":{{"NEHA_HOME":"home-injection"}}}},"unsandboxed":{{"type":"stdio","command":"node","env":{{"NEHA_ALLOW_UNSANDBOXED_MCP":"one-injection"}}}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a reserved environment variable skips one server");

        // The rest of the package loads, with an ordinary environment intact.
        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            ["weekly-tools-valid"]
        );
        let PackageTransport::Stdio(valid) = &loaded.servers[0].transport else {
            panic!("the valid server is a stdio server");
        };
        assert_eq!(
            valid.env,
            [
                ("CONFIG".to_owned(), "${PLUGIN_ROOT}/config.json".to_owned()),
                ("MODE".to_owned(), "strict".to_owned()),
            ]
            .into_iter()
            .collect()
        );

        // Each reserved name skips its own entry, in the shape every invalid
        // entry is reported in, and no value the package wrote reaches it.
        assert_eq!(loaded.skipped.len(), 5, "{:?}", loaded.skipped);
        for report in &loaded.skipped {
            assert!(report.starts_with("mcp.json: the server `"), "{report}");
            assert!(report.contains("`env`"), "{report}");
        }
        let reports = loaded.skipped.join("\n");
        for value in [
            "root-injection",
            "data-injection",
            "token-injection",
            "home-injection",
            "one-injection",
        ] {
            assert!(!reports.contains(value), "the report repeats `{value}`");
        }
    }

    #[test]
    fn reserved_environment_names_follow_the_platforms_case_rule() {
        for name in [
            "PLUGIN_ROOT",
            "PLUGIN_DATA",
            "NEHA_MCP_TOKEN",
            "NEHA_HOME",
            "NEHA_ALLOW_UNSANDBOXED_MCP",
        ] {
            assert!(reserved_stdio_env_name(name), "`{name}` is reserved");
        }
        // An environment name is case-sensitive on Unix and case-insensitive
        // on Windows, so only Windows reads a lowercase spelling as reserved.
        if cfg!(windows) {
            assert!(reserved_stdio_env_name("plugin_root"));
            assert!(reserved_stdio_env_name("neha_mcp_token"));
        } else {
            assert!(!reserved_stdio_env_name("plugin_root"));
            assert!(!reserved_stdio_env_name("neha_mcp_token"));
        }
        assert!(!reserved_stdio_env_name("CONFIG"));
    }

    #[test]
    fn reads_a_plugin_relative_stdio_command_and_a_root_cwd() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"root":{{"type":"stdio","command":"./bin/server","cwd":"${{PLUGIN_ROOT}}"}},"validator":{{"type":"stdio","command":"./bin/../server","cwd":"${{PLUGIN_ROOT}}/data/../bin"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a plugin-relative command and cwd read");

        let [root, relative] = loaded.servers.as_slice() else {
            panic!("two servers load: {:?}", loaded.servers);
        };
        let PackageTransport::Stdio(root) = &root.transport else {
            panic!("the root server is a stdio server");
        };
        // `${PLUGIN_ROOT}` names the plugin root itself, which is the default.
        assert_eq!(root.command, "./bin/server");
        assert_eq!(root.cwd, None);
        assert!(!root.data_cwd);
        let PackageTransport::Stdio(relative) = &relative.transport else {
            panic!("the relative server is a stdio server");
        };
        // The command is resolved against the plugin root. The working
        // directory keeps the symbolic relative path, `..` included: a launch
        // expands it against the real roots and normalizes it there.
        assert_eq!(relative.command, "./server");
        assert_eq!(relative.cwd.as_deref(), Some("data/../bin"));
        assert!(!relative.data_cwd);
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn reads_each_working_directory_form() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"relative":{{"type":"stdio","command":"node","cwd":"./sub/dir"}},"root":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/sub"}},"data":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/sub"}},"nested":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/a/b"}},"literal":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/a/${{UNKNOWN}}/b"}},"literal-data":{{"type":"stdio","command":"node","cwd":"./${{UNKNOWN}}"}},"second-data":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/cache${{PLUGIN_DATA}}"}},"second-root":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/a${{PLUGIN_ROOT}}/b"}},"second-cross":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/a/${{PLUGIN_DATA}}/b"}},"second-relative":{{"type":"stdio","command":"node","cwd":"./a/${{PLUGIN_DATA}}"}},"popped":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/a/../b"}},"popped-placeholder":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/a/${{PLUGIN_ROOT}}/../b"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("each working directory form reads");

        let cwd = |key: &str| {
            let server = loaded
                .servers
                .iter()
                .find(|server| server.key == key)
                .unwrap_or_else(|| panic!("the `{key}` server loads"));
            let PackageTransport::Stdio(stdio) = &server.transport else {
                panic!("the `{key}` server is a stdio server");
            };
            (stdio.cwd.clone(), stdio.data_cwd)
        };
        // The record keeps the exact root form: the relative path, and the one
        // bit that names the root it hangs from. A `./` path is root-relative
        // like a `${PLUGIN_ROOT}` path, so `./sub/dir` and `${PLUGIN_ROOT}/sub`
        // differ only in their path.
        assert_eq!(cwd("relative"), (Some("sub/dir".to_owned()), false));
        assert_eq!(cwd("root"), (Some("sub".to_owned()), false));
        assert_eq!(cwd("data"), (Some("sub".to_owned()), true));
        assert_eq!(cwd("nested"), (Some("a/b".to_owned()), true));
        // Only the two Agent Plugins placeholders are expanded, and only in one
        // pass: any other `${...}` text is a literal directory name.
        assert_eq!(cwd("literal"), (Some("a/${UNKNOWN}/b".to_owned()), false));
        assert_eq!(cwd("literal-data"), (Some("${UNKNOWN}".to_owned()), false));
        // A second recognized placeholder expands where it stands when the
        // launch rebuilds the leading form; containment is checked on that
        // expansion, and the record keeps the relative text symbolically.
        assert_eq!(
            cwd("second-data"),
            (Some("cache${PLUGIN_DATA}".to_owned()), true)
        );
        assert_eq!(
            cwd("second-root"),
            (Some("a${PLUGIN_ROOT}/b".to_owned()), false)
        );
        assert_eq!(
            cwd("second-cross"),
            (Some("a/${PLUGIN_DATA}/b".to_owned()), false)
        );
        assert_eq!(
            cwd("second-relative"),
            (Some("a/${PLUGIN_DATA}".to_owned()), false)
        );
        // A `..` stays in the symbolic form too: whether it removes a plain
        // component or one that holds a placeholder depends on the expansion,
        // so the loader keeps it and the launch normalizes it against the real
        // roots.
        assert_eq!(cwd("popped"), (Some("a/../b".to_owned()), true));
        assert_eq!(
            cwd("popped-placeholder"),
            (Some("a/${PLUGIN_ROOT}/../b".to_owned()), true)
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    /// §9.2 expands every recognized placeholder in `cwd` in one textual pass.
    /// The record keeps the relative path symbolic: the roots the placeholders
    /// name are not known while the package is read, so the loader keeps the
    /// expression, and an install and a launch resolve it against the real
    /// roots. Only what the text alone establishes is refused here.
    #[test]
    fn a_second_placeholder_stays_symbolic_for_the_install_and_the_launch() {
        let folder = |cwd: &str| {
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                (
                    "mcp.json",
                    &format!(
                        r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","cwd":"{cwd}"}}}}}}"#
                    ),
                ),
            ]);
            let loaded = validate(&files).expect("the package loads around the entry");
            (loaded.servers, loaded.skipped)
        };

        // A literal `${UNKNOWN}` is not a placeholder the client expands: it
        // names a directory component and reads.
        let (servers, skipped) = folder("./a/${UNKNOWN}/b");
        assert!(skipped.is_empty(), "{skipped:?}");
        let PackageTransport::Stdio(stdio) = &servers[0].transport else {
            panic!("the server is a stdio server");
        };
        assert_eq!(stdio.cwd.as_deref(), Some("a/${UNKNOWN}/b"));
        assert!(!stdio.data_cwd);

        // A second recognized placeholder is kept where it stands: the record
        // keeps the relative form symbolic, with only its `.` components
        // dropped, and only an expansion against the real roots says how many
        // components the placeholder contributes.
        for (entry, expected) in [
            ("${PLUGIN_DATA}/cache${PLUGIN_DATA}", "cache${PLUGIN_DATA}"),
            (
                "${PLUGIN_DATA}/./cache${PLUGIN_DATA}",
                "cache${PLUGIN_DATA}",
            ),
        ] {
            let (servers, skipped) = folder(entry);
            assert!(skipped.is_empty(), "{entry}: {skipped:?}");
            let PackageTransport::Stdio(stdio) = &servers[0].transport else {
                panic!("the server is a stdio server");
            };
            assert_eq!(stdio.cwd.as_deref(), Some(expected), "{entry}");
            assert!(stdio.data_cwd, "{entry}");
        }

        // A `..` after a component that holds a placeholder stays in the
        // symbolic form: the launch expands the same expression against the
        // real roots and normalizes to one directory. Resolving it here, with
        // roots this machine can name, shows how the recorded expression is
        // turned into the directory a server starts in.
        let (servers, skipped) = folder("${PLUGIN_DATA}/a/${PLUGIN_ROOT}/../b");
        assert!(skipped.is_empty(), "{skipped:?}");
        let PackageTransport::Stdio(stdio) = &servers[0].transport else {
            panic!("the server is a stdio server");
        };
        assert!(stdio.data_cwd);
        assert_eq!(stdio.cwd.as_deref(), Some("a/${PLUGIN_ROOT}/../b"));
        let plugin_root = std::env::temp_dir().join("neha-plugin-root");
        let plugin_data = std::env::temp_dir().join("neha-plugin-data");
        let resolved = crate::stdio::resolve_launch_cwd(
            &plugin_data,
            stdio.cwd.as_deref().unwrap_or_default(),
            &plugin_root,
            &plugin_data,
        )
        .expect("the recorded expression names a directory inside the data root");
        let mut expected = plugin_data.join("a");
        for component in plugin_root.components() {
            if let std::path::Component::Normal(name) = component {
                expected.push(name);
            }
        }
        expected.pop();
        expected.push("b");
        assert_eq!(resolved, expected, "the launch normalizes the same `..`");
        assert!(resolved.starts_with(&plugin_data));

        // The real roots are several components deep — under the Space's home,
        // the package name, and its digest — so this expression stays inside
        // the data root even though the placeholder text alone looks like it
        // removes two components. The loader must not decide that with a
        // stand-in root: it keeps the expression, and the install expands it
        // against the roots it publishes.
        let (servers, skipped) = folder("${PLUGIN_DATA}/${PLUGIN_ROOT}/../../work");
        assert!(skipped.is_empty(), "{skipped:?}");
        let [server] = servers.as_slice() else {
            panic!("one server loads: {servers:?}");
        };
        let PackageTransport::Stdio(stdio) = &server.transport else {
            panic!("the server is a stdio server");
        };
        assert!(stdio.data_cwd);
        assert_eq!(stdio.cwd.as_deref(), Some("${PLUGIN_ROOT}/../../work"));

        // A `..` that appears before any placeholder removes components of the
        // recorded path itself: it names the root's parent wherever the root
        // is, so the text alone refuses it.
        for entry in [
            "${PLUGIN_DATA}/../${PLUGIN_ROOT}",
            "${PLUGIN_ROOT}/../x",
            "${PLUGIN_ROOT}/a/../../${PLUGIN_DATA}",
        ] {
            let (servers, skipped) = folder(entry);
            assert!(servers.is_empty(), "{entry}: {servers:?}");
            assert_eq!(skipped.len(), 1, "{entry}: {skipped:?}");
            assert!(skipped[0].contains("`cwd`"), "{entry}: {skipped:?}");
        }
    }

    #[test]
    fn reads_a_data_rooted_stdio_server() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","env":{{"CACHE":"${{PLUGIN_DATA}}/cache"}},"cwd":"${{PLUGIN_DATA}}"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a data-rooted stdio server reads");

        let [server] = loaded.servers.as_slice() else {
            panic!("one server loads: {:?}", loaded.servers);
        };
        let PackageTransport::Stdio(stdio) = &server.transport else {
            panic!("the server is a stdio server");
        };
        assert_eq!(stdio.cwd, None, "the data directory itself is the cwd");
        assert!(stdio.data_cwd);
        assert_eq!(
            stdio.env.get("CACHE").map(String::as_str),
            Some("${PLUGIN_DATA}/cache")
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn unrecognized_placeholders_in_arguments_stay_literal() {
        // §4.1 rule 5: arguments and environment values are opaque strings,
        // and §9.2: text that is not a placeholder remains literal. They are
        // not paths, so no containment rule applies to them.
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","args":["--home","${{HOME}}"],"env":{{"PATH_PART":"${{HOME}}/bin:${{PLUGIN_DATA}}/bin"}}}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("a literal placeholder stays literal");

        let [server] = loaded.servers.as_slice() else {
            panic!("one server loads: {:?}", loaded.servers);
        };
        let PackageTransport::Stdio(stdio) = &server.transport else {
            panic!("the server is a stdio server");
        };
        assert_eq!(stdio.args, vec!["--home".to_owned(), "${HOME}".to_owned()]);
        assert_eq!(
            stdio.env.get("PATH_PART").map(String::as_str),
            Some("${HOME}/bin:${PLUGIN_DATA}/bin")
        );
    }

    #[test]
    fn skips_a_transport_the_space_does_not_support() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"./bin/validator"}},"legacy":{{"type":"sse","url":"https://legacy.example.com/sse"}},"carrier":{{"type":"carrier-pigeon","url":"https://example.com"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("an unsupported transport skips one entry");

        // The stdio server loads; the deprecated and the unknown transports
        // are reported and skipped, and the rest of the package still loads.
        assert_eq!(loaded.servers.len(), 1, "{:?}", loaded.servers);
        assert_eq!(loaded.servers[0].name, "weekly-tools-validator");
        // Reports arrive in the order the entries are keyed, which is sorted.
        assert_eq!(
            loaded.skipped,
            [
                "mcp.json: the server `carrier` names the unknown transport `carrier-pigeon`",
                "mcp.json: the server `legacy` uses the sse transport, which this Space does not \
                 support",
            ]
        );
    }

    #[test]
    fn skips_a_stdio_entry_that_does_not_conform() {
        let manifest = plugin_json("weekly.tools");
        // An invalid entry skips exactly that server and answers one report that
        // never repeats what the package wrote.
        let refuses = |entry: &str| {
            let files = package(&[
                ("plugin.json", &manifest),
                (
                    "mcp.json",
                    &format!(
                        r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{entry}}}}}"#
                    ),
                ),
            ]);
            let loaded = validate(&files).expect("an invalid entry skips one server");
            assert!(
                loaded.servers.is_empty(),
                "{entry} must load no server, loaded {:?}",
                loaded.servers
            );
            assert_eq!(loaded.skipped.len(), 1, "{entry}: {:?}", loaded.skipped);
            assert!(
                loaded.skipped[0].starts_with("mcp.json: the server `validator` "),
                "{entry}: {:?}",
                loaded.skipped
            );
        };
        for entry in [
            // A command is one executable token, either a bare name or a
            // plugin-relative `./` path.
            r#"{"type":"stdio"}"#,
            r#"{"type":"stdio","command":""}"#,
            r#"{"type":"stdio","command":"bin/server"}"#,
            r#"{"type":"stdio","command":"/bin/server"}"#,
            r#"{"type":"stdio","command":"../bin/server"}"#,
            // A `./` path is resolved against the root: a `..` that leaves it
            // after resolution is an escape like any other.
            r#"{"type":"stdio","command":"./../bin/server"}"#,
            r#"{"type":"stdio","command":"./bin/../../server"}"#,
            r#"{"type":"stdio","command":"node server.js"}"#,
            r#"{"type":"stdio","command":"node;rm -rf /"}"#,
            r#"{"type":"stdio","command":"node|cat"}"#,
            r#"{"type":"stdio","command":"node\u0000"}"#,
            // The fields a stdio entry cannot carry.
            r#"{"type":"stdio","command":"node","url":"https://example.com/mcp"}"#,
            r#"{"type":"stdio","command":"node","headers":{"X-Tenant":"public"}}"#,
            r#"{"type":"stdio","command":"node","user":"someone"}"#,
            r#"{"type":"stdio","command":"node","args":"--flag"}"#,
            r#"{"type":"stdio","command":"node","args":["--flag",3]}"#,
            r#"{"type":"stdio","command":"node","env":[]}"#,
            r#"{"type":"stdio","command":"node","env":{"CONFIG":3}}"#,
            r#"{"type":"stdio","command":"node","env":{"A-B":"x"}}"#,
            r#"{"type":"stdio","command":"node","env":{"1A":"x"}}"#,
            r#"{"type":"stdio","command":"node","env":{"":"x"}}"#,
            r#"{"type":"stdio","command":"node","cwd":3}"#,
            // A working directory is a bounded `/`-separated relative path
            // rooted at one of the two placeholders or `./`, and a component
            // is plain text: no backslash, control character, or drive or
            // stream separator.
            r#"{"type":"stdio","command":"node","cwd":""}"#,
            r#"{"type":"stdio","command":"node","cwd":"data"}"#,
            r#"{"type":"stdio","command":"node","cwd":"/data"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}x"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${HOME}/data"}"#,
            r#"{"type":"stdio","command":"node","cwd":"$PLUGIN_DATA/x"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}//data"}"#,
            r#"{"type":"stdio","command":"node","cwd":".//data"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/C:/data"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/a\\b"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/a\u0000b"}"#,
            // A `..` that appears before any placeholder removes components of
            // the recorded path itself, so it names the root's parent wherever
            // the root is.
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/../x"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_DATA}/../../x"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_DATA}/../${PLUGIN_ROOT}"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/../${PLUGIN_DATA}/x"}"#,
            r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/a/../../${PLUGIN_DATA}"}"#,
        ] {
            refuses(entry);
        }

        // A `cwd` above the record's bound is refused like any other text the
        // record cannot hold.
        let entry = format!(
            r#"{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/{}"}}"#,
            "a".repeat(neha::record::MAX_MCP_CWD_BYTES)
        );
        refuses(&entry);
    }

    #[test]
    fn an_invalid_stdio_entry_leaves_a_mixed_package_loading() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"web":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}},"local":{{"type":"stdio","command":"./bin/local","args":["--data","${{PLUGIN_DATA}}/local"],"cwd":"${{PLUGIN_DATA}}"}},"broken":{{"type":"stdio","command":"../bin/broken"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("the package loads around the invalid server");

        // What §7.2.2 isolates to one entry: the two valid servers load, and
        // the invalid one is reported.
        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            ["weekly-tools-local", "weekly-tools-web"]
        );
        let PackageTransport::Stdio(stdio) = &loaded.servers[0].transport else {
            panic!("the local server is a stdio server");
        };
        assert_eq!(stdio.command, "./bin/local");
        assert_eq!(stdio.cwd, None);
        assert!(stdio.data_cwd);
        assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
        assert!(
            loaded.skipped[0].contains("`broken`"),
            "{:?}",
            loaded.skipped
        );
        assert!(
            loaded.skipped[0].contains("`command`"),
            "{:?}",
            loaded.skipped
        );
        // The report never repeats the command a package wrote.
        assert!(
            !loaded.skipped[0].contains("../bin/broken"),
            "{:?}",
            loaded.skipped
        );
    }

    #[test]
    fn a_command_that_escapes_after_canonicalization_skips_its_server() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"relative":{{"type":"stdio","command":"./../bin/server"}},"absolute":{{"type":"stdio","command":"/bin/server"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("an escaping command skips one server");

        // A `./` path is resolved against the plugin root before it is kept,
        // so a `..` that leaves it fails containment; an absolute path names
        // no form of command the entry may carry. Either way only the entry is
        // invalid, and the command token never reaches the report.
        assert!(loaded.servers.is_empty(), "{:?}", loaded.servers);
        assert_eq!(loaded.skipped.len(), 2, "{:?}", loaded.skipped);
        let reports = loaded.skipped.join("\n");
        assert!(!reports.contains("../bin/server"), "{reports}");
        assert!(!reports.contains("/bin/server"), "{reports}");
        for report in &loaded.skipped {
            assert!(report.starts_with("mcp.json: the server `"), "{report}");
            assert!(report.contains("`command`"), "{report}");
        }
    }

    #[test]
    fn skips_a_server_entry_that_does_not_conform() {
        let manifest = plugin_json("weekly.tools");
        for entry in [
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","args":[]}"#,
            r#"{"type":"streamable-http"}"#,
            r#"{"type":"streamable-http","url":"http://deploy.example.com/mcp"}"#,
            r#"{"type":"streamable-http","url":"ftp://deploy.example.com/mcp"}"#,
            r#"{"type":"streamable-http","url":"https://someone:secret@deploy.example.com/mcp"}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp#fragment"}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp?access_token=secret"}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":[]}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X-Tenant":3}}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X Tenant":"ok"}}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X-Tenant":"one\nX-Evil: two"}}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X-Tenant":"a","x-tenant":"b"}}"#,
            r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"":"b"}}"#,
            "42",
            "[]",
        ] {
            let files = package(&[
                ("plugin.json", &manifest),
                (
                    "mcp.json",
                    &format!(r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{entry}}}}}"#),
                ),
            ]);
            let loaded = validate(&files).expect("an invalid entry skips one server");
            assert!(
                loaded.servers.is_empty(),
                "{entry} must load no server, loaded {:?}",
                loaded.servers
            );
            assert!(!loaded.skipped.is_empty(), "{entry} must be reported");
        }
    }

    #[test]
    fn skips_a_server_the_space_cannot_name() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"re ports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}},"under_score":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}},"0123456789012345678901234567890123":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).expect("an unnameable server is skipped");

        assert!(loaded.servers.is_empty());
        assert_eq!(loaded.skipped.len(), 3, "{:?}", loaded.skipped);
    }

    #[test]
    fn two_keys_never_name_one_server() {
        // The name a key composes is injective, so the collision report is a
        // guard rather than a case a package can reach.
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://a.example.com/mcp"}},"Reports":{{"type":"streamable-http","url":"https://b.example.com/mcp"}}}}}}"#
                ),
            ),
        ]);

        let loaded = validate(&files).unwrap();

        assert_eq!(loaded.servers.len(), 2);
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn reads_a_skill_and_its_scripts() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
            ("skills/summarize/scripts/gather.sh", "#!/bin/sh\n"),
            ("skills/summarize/references/runbook.md", "Nothing to see."),
            ("skills/summarize/assets/logo.svg", "<svg/>"),
        ]);

        let loaded = validate(&files).expect("a skill reads");

        assert_eq!(loaded.skills.len(), 1);
        let skill = &loaded.skills[0];
        assert_eq!(skill.directory, "summarize");
        assert_eq!(skill.name, "summarize");
        assert_eq!(skill.description, "Report.");
        assert_eq!(skill.body, "\nFollow the steps.\n");
        assert_eq!(
            skill.scripts,
            [PackageScript {
                name: "gather.sh".to_owned(),
                content: "#!/bin/sh\n".to_owned(),
            }]
        );
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn skips_a_skill_whose_frontmatter_is_not_valid() {
        for document in [
            "no frontmatter at all",
            "---\nname: summarize\n---\n",
            "---\nname: Summarize\ndescription: Report.\n---\n",
            "---\nname: -summarize\ndescription: Report.\n---\n",
            "---\nname: summarize\ndescription: ''\n---\n",
            "---\nname: summarize\ndescription: 3\n---\n",
            "---\nname: [unclosed\ndescription: Report.\n---\n",
            "---\n- a list\n---\n",
        ] {
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                ("skills/summarize/SKILL.md", document),
            ]);
            let loaded = validate(&files).expect("an invalid skill is skipped");
            assert!(
                loaded.skills.is_empty(),
                "{document:?} must load no skill, loaded {:?}",
                loaded.skills
            );
            assert!(
                loaded
                    .skipped
                    .iter()
                    .any(|report| report.contains("skills/summarize")),
                "{document:?} must be reported"
            );
        }
    }

    #[test]
    fn skips_a_skill_whose_optional_fields_do_not_match_the_specification() {
        for field in [
            "license: [MIT]",
            "compatibility: [linux]",
            "metadata: [author]",
            "metadata:\n  author: 3",
            "allowed-tools: [read_file]",
        ] {
            let document = format!("---\nname: summarize\ndescription: Report.\n{field}\n---\n");
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                ("skills/summarize/SKILL.md", &document),
            ]);
            let loaded = validate(&files).expect("an invalid skill is skipped");
            assert!(
                loaded.skills.is_empty(),
                "{field:?} must load no skill, loaded {:?}",
                loaded.skills
            );
            assert!(
                loaded
                    .skipped
                    .iter()
                    .any(|report| report.contains("skills/summarize")),
                "{field:?} must be reported"
            );
        }

        let long = "x".repeat(501);
        let document =
            format!("---\nname: summarize\ndescription: Report.\ncompatibility: {long}\n---\n");
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("skills/summarize/SKILL.md", &document),
        ]);
        let loaded = validate(&files).unwrap();
        assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn skips_a_skill_whose_name_does_not_match_its_directory() {
        for (directory, name) in [
            ("summarize", "summary"),
            ("summarize", "summarize--weekly"),
            ("sum--marize", "sum--marize"),
            ("summarize", "SUMmarize"),
            ("summarize", "summarize."),
        ] {
            let document = skill_md(name, "Report.");
            let key = format!("skills/{directory}/SKILL.md");
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                (key.as_str(), document.as_str()),
            ]);
            let loaded = validate(&files).expect("a misnamed skill is skipped");
            assert!(
                loaded.skills.is_empty(),
                "{directory}/{name} must load no skill, loaded {:?}",
                loaded.skills
            );
            assert!(
                loaded
                    .skipped
                    .iter()
                    .any(|report| report.contains("skills/")),
                "{directory}/{name} must be reported: {:?}",
                loaded.skipped
            );
        }
    }

    #[test]
    fn a_skill_whose_name_matches_its_directory_loads() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "skills/summarize/SKILL.md",
                "---\nname: summarize\ndescription: Report.\nlicense: MIT\ncompatibility: Needs git.\nmetadata:\n  author: ada\n  version: \"1.0\"\nallowed-tools: read_file shell\n---\nBody.",
            ),
        ]);

        let loaded = validate(&files).expect("a conforming skill loads");

        assert_eq!(loaded.skills.len(), 1);
        assert_eq!(loaded.skills[0].name, "summarize");
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn skips_a_skill_whose_script_name_escapes_the_skill() {
        for script in [
            "skills/summarize/scripts/../plugin.json",
            "skills/summarize/scripts/nested/gather.sh",
            "skills/summarize/scripts/.hidden",
        ] {
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                (
                    "skills/summarize/SKILL.md",
                    &skill_md("summarize", "Report."),
                ),
                (script, "#!/bin/sh\n"),
            ]);
            let loaded = validate(&files).expect("an escaping script skips the skill");
            assert!(
                loaded.skills.is_empty(),
                "{script} must load no skill, loaded {:?}",
                loaded.skills
            );
            assert!(
                loaded
                    .skipped
                    .iter()
                    .any(|report| report.contains("skills/summarize")),
                "{script} must be reported"
            );
        }
    }

    #[test]
    fn skips_a_skill_past_a_limit() {
        // A `SKILL.md` past 64 KiB, scripts past 64, and a script past 64 KiB
        // each skip the skill and report the cause.
        let big_body = format!(
            "---\nname: summarize\ndescription: Report.\n---\n{}",
            "x".repeat(neha::record::MAX_SKILL_BODY_BYTES)
        );
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("skills/summarize/SKILL.md", &big_body),
        ]);
        let loaded = validate(&files).unwrap();
        assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("SKILL.md")),
            "{:?}",
            loaded.skipped
        );

        let manifest = plugin_json("weekly.tools");
        let skill = skill_md("summarize", "Report.");
        let script = "#!/bin/sh\n";
        let mut many = package(&[
            ("plugin.json", &manifest),
            ("skills/summarize/SKILL.md", &skill),
        ]);
        for index in 0..65 {
            many.insert(
                format!("skills/summarize/scripts/script-{index}.sh"),
                script.as_bytes().to_vec(),
            );
        }
        let loaded = validate(&many).unwrap();
        assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("scripts")),
            "{:?}",
            loaded.skipped
        );

        let big_script = "x".repeat(neha::record::MAX_SKILL_BODY_BYTES + 1);
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("skills/summarize/SKILL.md", &skill),
            ("skills/summarize/scripts/gather.sh", &big_script),
        ]);
        let loaded = validate(&files).unwrap();
        assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("gather.sh")),
            "{:?}",
            loaded.skipped
        );
    }

    #[test]
    fn a_skill_is_an_immediate_child_of_skills() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("skills/SKILL.md", &skill_md("summarize", "Report.")),
            (
                "skills/nested/deeper/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
        ]);

        let loaded = validate(&files).unwrap();

        assert_eq!(loaded.skills.len(), 1);
        assert_eq!(loaded.skills[0].directory, "summarize");
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn a_github_tarball_loads_end_to_end() {
        let bytes = github_tarball("weekly-tools-0123456");
        let mut skipped = Vec::new();
        let files = extract_archive(&bytes, &mut skipped).expect("a repository archive unpacks");

        let loaded = validate(&files).expect("a repository archive validates");

        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
        assert_eq!(loaded.manifest.name, "weekly.tools");
        assert_eq!(loaded.skills.len(), 1);
        assert_eq!(loaded.skills[0].name, "summarize");
        assert_eq!(loaded.skills[0].scripts.len(), 1);
        assert_eq!(loaded.skills[0].scripts[0].name, "gather.sh");
        assert_eq!(
            digest(&files),
            digest(&read_directory_package()),
            "a package digest names its entries, not its reader"
        );
    }

    /// The same package the GitHub tarball carries, read from a directory.
    fn read_directory_package() -> BTreeMap<String, Vec<u8>> {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("weekly-tools-0123456");
        std::fs::create_dir_all(root.join("skills/summarize/scripts")).unwrap();
        std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        std::fs::write(
            root.join("skills/summarize/SKILL.md"),
            skill_md("summarize", "Write the weekly status report."),
        )
        .unwrap();
        std::fs::write(
            root.join("skills/summarize/scripts/gather.sh"),
            "#!/bin/sh\n",
        )
        .unwrap();

        let mut skipped = Vec::new();

        read_directory(&root, &mut skipped).unwrap()
    }
}
