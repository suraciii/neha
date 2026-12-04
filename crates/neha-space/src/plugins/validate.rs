//! Package interpretation and validation.
//!
//! This module owns the package model and the Agent Plugins manifest, skill,
//! and client extension rules. The MCP module owns `mcp.json`; the parent
//! module re-exports the model and [`validate()`] as the package-reading entry
//! point.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use neha::record::{MAX_SKILL_BODY_BYTES, valid_script_name, valid_skill_file_path};
use semver::{Version, VersionReq};

use super::{MAX_PACKAGE_FILE_BYTES, PluginError};

mod mcp;
pub use mcp::{MCP_SCHEMA, PackageServer, PackageTransport};

#[cfg(test)]
mod test_support;

/// The most bytes one package image carries: its icon or its preview.
///
/// An image is a package file, so this limit never exceeds
/// [`MAX_PACKAGE_FILE_BYTES`](super::MAX_PACKAGE_FILE_BYTES).
pub const MAX_PACKAGE_ASSET_BYTES: u64 = 256 * 1024;
/// The most bytes a homepage may carry to be shown as the page's link.
pub const MAX_HOMEPAGE_BYTES: usize = 2048;
/// The Agent Plugins version this Space reads.
pub const PLUGIN_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
/// The client extension namespace this Space reads in `plugin.json`.
pub const CLIENT_EXTENSION: &str = "ai.neha";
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
    /// The reference documents it carries under `references/`.
    pub references: Vec<PackageFile>,
    /// The assets it carries under `assets/`.
    pub assets: Vec<PackageFile>,
}

/// One script of a skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageScript {
    /// The file name within the skill, one path component.
    pub name: String,
    /// The bytes of the script.
    pub content: String,
}

/// One reference or asset of a skill, as bytes read from the package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageFile {
    /// The skill-relative path of the file.
    pub name: String,
    /// The bytes of the file.
    pub content: Vec<u8>,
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

/// The most scripts one skill carries.
const MAX_SKILL_SCRIPTS: usize = 64;
/// The most references or assets one skill carries in each directory.
const MAX_SKILL_FILES: usize = 64;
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
    let servers = mcp::read_servers(files, &manifest.name, &mut skipped);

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
        match read_scripts(files, directory)
            .and_then(|scripts| {
                read_skill_files(files, directory, "references", true)
                    .map(|references| (scripts, references))
            })
            .and_then(|(scripts, references)| {
                read_skill_files(files, directory, "assets", false)
                    .map(|assets| (scripts, references, assets))
            }) {
            Ok((scripts, references, assets)) => skills.push(PackageSkill {
                directory: directory.to_owned(),
                name: document.name,
                description: document.description,
                body: document.body,
                scripts,
                references,
                assets,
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

/// Reads one of a skill's supplementary directories.
fn read_skill_files(
    files: &BTreeMap<String, Vec<u8>>,
    directory: &str,
    kind: &str,
    text: bool,
) -> Result<Vec<PackageFile>, String> {
    let prefix = format!("skills/{directory}/{kind}/");
    let mut found = Vec::new();
    for (key, bytes) in files.range(prefix.clone()..) {
        if !key.starts_with(&prefix) {
            break;
        }
        let name = &key[prefix.len()..];
        if !valid_skill_file_path(name) {
            return Err(format!(
                "the {kind} file `{name}` is not a relative path inside its directory"
            ));
        }
        if found.len() >= MAX_SKILL_FILES {
            return Err(format!(
                "a skill carries at most {MAX_SKILL_FILES} {kind} files"
            ));
        }
        if bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
            return Err(format!(
                "the {kind} file `{name}` is at most {MAX_PACKAGE_FILE_BYTES} bytes"
            ));
        }
        if text && std::str::from_utf8(bytes).is_err() {
            return Err(format!("the {kind} file `{name}` is not text"));
        }
        found.push(PackageFile {
            name: name.to_owned(),
            content: bytes.clone(),
        });
    }

    Ok(found)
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

    use super::super::{digest, extract_archive, read_directory};
    use super::test_support::{package, plugin_json, skill_md};
    use super::{
        AssetMediaType, MAX_PACKAGE_ASSET_BYTES, PLUGIN_SCHEMA, PackageScript, PluginError,
        validate,
    };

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
        assert_eq!(skill.references[0].name, "runbook.md");
        assert_eq!(skill.references[0].content, b"Nothing to see.");
        assert_eq!(skill.assets[0].name, "logo.svg");
        assert_eq!(skill.assets[0].content, b"<svg/>");
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    }

    #[test]
    fn skill_companions_use_the_package_file_limit() {
        let limit = super::super::MAX_PACKAGE_FILE_BYTES as usize;
        for path in ["references/runbook.md", "assets/logo.svg"] {
            let exact = "x".repeat(limit);
            let key = format!("skills/summarize/{path}");
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                (
                    "skills/summarize/SKILL.md",
                    &skill_md("summarize", "Report."),
                ),
                (&key, &exact),
            ]);
            let loaded = validate(&files).expect("a companion at the package file limit reads");
            assert_eq!(loaded.skills.len(), 1, "{path}");

            let too_big = "x".repeat(limit + 1);
            let files = package(&[
                ("plugin.json", &plugin_json("weekly.tools")),
                (
                    "skills/summarize/SKILL.md",
                    &skill_md("summarize", "Report."),
                ),
                (&key, &too_big),
            ]);
            let loaded = validate(&files).expect("an oversized companion is reported");
            assert!(loaded.skills.is_empty(), "{path}");
            assert!(
                loaded.skipped.iter().any(|line| {
                    line.contains(&super::super::MAX_PACKAGE_FILE_BYTES.to_string())
                }),
                "{:?}",
                loaded.skipped
            );
        }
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
