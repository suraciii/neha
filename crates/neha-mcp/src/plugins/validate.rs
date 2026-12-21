//! Package interpretation and validation.
//!
//! This module owns the package model and the Agent Plugins manifest, skill,
//! and client extension rules. The MCP module owns `mcp.json`; the parent
//! module re-exports the model and [`validate()`] as the package-reading entry
//! point.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use neha::record::{
    MAX_SKILL_BODY_BYTES, OutgoingDraftSpec, valid_script_name, valid_skill_file_path,
};
use semver::{Version, VersionReq};

use super::{MAX_PACKAGE_FILE_BYTES, PluginError};

mod mcp;
pub use mcp::{MCP_SCHEMA, MCP_SCHEMAS, PackageServer, PackageTransport};
pub(crate) use mcp::{check_http_server, valid_server_name};

#[cfg(test)]
mod test_support;

/// The most bytes one package image carries: its icon or its preview.
///
/// An image is a package file, so this limit never exceeds
/// [`MAX_PACKAGE_FILE_BYTES`](super::MAX_PACKAGE_FILE_BYTES).
pub const MAX_PACKAGE_ASSET_BYTES: u64 = 256 * 1024;
/// The most bytes a homepage may carry to be shown as the page's link.
pub const MAX_HOMEPAGE_BYTES: usize = 2048;
/// The most bytes a package's setup prompt may carry.
pub const MAX_SETUP_PROMPT_BYTES: usize = 1024;

/// Whether the text is a homepage address: an HTTPS URL with a host, or an
/// HTTP URL on a loopback host, at most [`MAX_HOMEPAGE_BYTES`] bytes, with no
/// whitespace, control character, or user information.
///
/// A page shows its homepage as a link, so `javascript:` or `data:` text, a
/// credential-bearing URL, plain HTTP away from this machine, or an address
/// without a host is refused rather than stored as a destination.
#[must_use]
pub fn safe_homepage(text: &str) -> bool {
    if text.len() > MAX_HOMEPAGE_BYTES
        || text
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return false;
    }
    let Ok(address) = reqwest::Url::parse(text) else {
        return false;
    };
    let transport = match address.scheme() {
        "https" => address.has_host(),
        "http" => crate::net::url_is_loopback(&address),
        _ => false,
    };
    transport && address.has_host() && address.username().is_empty() && address.password().is_none()
}
/// The Agent Plugins version this Space synthesizes and reads by default.
pub const PLUGIN_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
/// The Agent Plugins 1.1.0 manifest schema this Space also reads.
const PLUGIN_SCHEMA_1_1: &str = "https://agent-plugins.org/schemas/1.1.0/plugin.schema.json";
/// The Agent Plugins manifest schema versions this Space reads.
pub const PLUGIN_SCHEMAS: [&str; 2] = [PLUGIN_SCHEMA, PLUGIN_SCHEMA_1_1];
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
    /// Whether every run of this script must ask the User first.
    pub always_ask: bool,
    /// Whether every run of this script is read-only, so its Approval card
    /// need not call it irreversible.
    pub read_only: bool,
    /// Whether running this script reads content from outside the Computer.
    pub external_read: bool,
    /// The editable outgoing draft this script sends, when it sends one.
    pub outgoing_draft: Option<OutgoingDraftSpec>,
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
    /// MCP tools whose calls become editable outgoing drafts.
    pub mcp_outgoing_drafts: BTreeMap<String, OutgoingDraftSpec>,
    /// The package declares `mcpOutgoingDrafts` but it cannot be trusted.
    ///
    /// An unreadable declaration must force ordinary approval for every tool
    /// of the package instead of silently dropping the gate.
    pub mcp_outgoing_drafts_forced: bool,
    /// How the User's Bot sets up the package's credential, when it declares it.
    pub setup: Option<neha::plugin::PackageSetup>,
    /// What was reported and ignored while loading, one line each.
    pub skipped: Vec<String>,
}

impl Package {
    /// Whether this package supports the named Neha version.
    ///
    /// A package that declares no range supports every version. A release is
    /// matched as SemVer 2.0 defines it. A prerelease is matched against its
    /// release (`major.minor.patch`) unless the range names a prerelease of the
    /// same release: Neha publishes Stable and Beta releases of one CalVer
    /// version, so `>=2026.12.0` admits `2026.12.0-beta.1` while
    /// `>=2026.12.0-beta.2` stays a strict prerelease comparison.
    #[must_use]
    pub fn supports(&self, version: &Version) -> bool {
        let Some(engines) = self.engines.as_ref() else {
            return true;
        };
        if version.pre.is_empty() || names_prerelease_of(engines, version) {
            return engines.matches(version);
        }
        engines.matches(&Version::new(version.major, version.minor, version.patch))
    }
}

/// Whether the range names a prerelease of exactly this version.
fn names_prerelease_of(engines: &VersionReq, version: &Version) -> bool {
    engines.comparators.iter().any(|comparator| {
        comparator.major == version.major
            && comparator.minor == Some(version.minor)
            && comparator.patch == Some(version.patch)
            && !comparator.pre.is_empty()
    })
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

    /// Returns the file extension a package asset of this type carries.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    /// Parses the media type a data URL names, for the image types an asset may carry.
    #[must_use]
    pub fn from_mime(mime: &str) -> Option<Self> {
        match mime {
            "image/svg+xml" => Some(Self::Svg),
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            _ => None,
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
/// The fields Agent Plugins 1.1.0 adds to the closed schema of §5.2.
const MANIFEST_FIELDS_1_1: [&str; 3] = ["displayName", "privacyPolicyUrl", "termsOfServiceUrl"];
/// The host manifests read as read-only compatibility, in the order one is
/// picked when the root `plugin.json` is absent: Claude first, then Cursor.
const HOST_MANIFESTS: [&str; 2] = [".claude-plugin/plugin.json", ".cursor-plugin/plugin.json"];
/// The fields of a host manifest mapped into the package manifest.
const HOST_MANIFEST_FIELDS: [&str; 6] = [
    "name",
    "version",
    "description",
    "author",
    "homepage",
    "keywords",
];

/// One Agent Plugins specification version this Space reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentPluginsVersion {
    /// Agent Plugins 1.0.0.
    V1_0,
    /// Agent Plugins 1.1.0.
    V1_1,
}

impl AgentPluginsVersion {
    /// Reads the version a manifest `$schema` names, or `None` for one this
    /// Space does not read.
    fn from_plugin_schema(schema: &str) -> Option<Self> {
        match schema {
            PLUGIN_SCHEMA => Some(Self::V1_0),
            PLUGIN_SCHEMA_1_1 => Some(Self::V1_1),
            _ => None,
        }
    }

    /// The `mcp.json` schema that must pair with this manifest version.
    fn mcp_schema(self) -> &'static str {
        match self {
            Self::V1_0 => mcp::MCP_SCHEMA,
            Self::V1_1 => mcp::MCP_SCHEMA_1_1,
        }
    }

    /// Whether the manifest version carries the named top-level field.
    fn knows_field(self, field: &str) -> bool {
        MANIFEST_FIELDS.contains(&field)
            || (self == Self::V1_1 && MANIFEST_FIELDS_1_1.contains(&field))
    }
}

/// Where a package's manifest was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifestSource {
    /// The Agent Plugins `plugin.json` at the package root.
    AgentPlugins(AgentPluginsVersion),
    /// A read-only host manifest at this package path.
    Host(&'static str),
}

impl ManifestSource {
    /// The package-relative path of the manifest.
    fn path(self) -> &'static str {
        match self {
            Self::AgentPlugins(_) => "plugin.json",
            Self::Host(path) => path,
        }
    }

    /// The `mcp.json` schema the package requires, when its manifest pins one.
    fn expected_mcp_schema(self) -> Option<&'static str> {
        match self {
            Self::AgentPlugins(version) => Some(version.mcp_schema()),
            Self::Host(_) => None,
        }
    }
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
    let (mut manifest, source, mut skipped) = read_manifest(files)?;
    // A host manifest may name its MCP configuration in the root `.mcp.json`
    // real Claude and Cursor plugins use, read only when no standard `mcp.json`
    // is present. A root `plugin.json` still requires the standard file.
    let host_mcp = matches!(source, ManifestSource::Host(_))
        && !files.contains_key("mcp.json")
        && files.contains_key(".mcp.json");
    match source {
        ManifestSource::AgentPlugins(_) => {
            // The Agent Plugins manifest wins; a host manifest beside it is
            // data the package does not read, so it is reported and ignored.
            for host in HOST_MANIFESTS {
                if files.contains_key(host) {
                    skipped.push(format!(
                        "{host}: the root `plugin.json` is the manifest, so this host manifest is \
                         ignored"
                    ));
                }
            }
        }
        ManifestSource::Host(path) => {
            report_host_only_files(files, path, host_mcp, &mut skipped);
        }
    }
    // The page shows a homepage as its link destination, so it keeps one only
    // whole and only when it is a safe destination: an address longer than the
    // page bounds, or one that is not HTTPS or loopback HTTP, is reported and
    // left out rather than clipped or linked as the package never declared.
    if let Some(homepage) = manifest.homepage.take() {
        if homepage.len() > MAX_HOMEPAGE_BYTES {
            skipped.push(format!(
                "{}: the `homepage` field is longer than {MAX_HOMEPAGE_BYTES} bytes, so the page \
                 does not link it",
                source.path()
            ));
        } else if !safe_homepage(&homepage) {
            skipped.push(format!(
                "{}: the `homepage` field is not an https address, or an http address on a \
                 loopback host, with no user information, so the page does not link it",
                source.path()
            ));
        } else {
            manifest.homepage = Some(homepage);
        }
    }
    let client = read_client_extension(files, &mut skipped);
    let skills = read_skills(files, &client.scripts, &mut skipped);
    let mut servers = if host_mcp {
        mcp::read_host_servers(files, &manifest.name, &mut skipped)
    } else {
        mcp::read_servers(
            files,
            &manifest.name,
            source.expected_mcp_schema(),
            &mut skipped,
        )
    };
    for server in &mut servers {
        server.auth_required = client.auth_required_servers.contains(&server.key);
    }
    // Setup is connection guidance for a pure-Skill package. A package with
    // MCP servers has its own connection UI, so a setup declaration beside
    // servers would be accepted but invisible; report and ignore it instead.
    let setup = if servers.is_empty() {
        client.setup
    } else {
        if client.setup.is_some() {
            skipped.push(
                "plugin.json: `extensions[\"ai.neha\"].setup` is only for a package with no MCP \
                 servers, so it is ignored"
                    .to_owned(),
            );
        }
        None
    };

    Ok(Package {
        manifest,
        skills,
        servers,
        icon: client.icon,
        preview: client.preview,
        engines: client.engines,
        mcp_outgoing_drafts: client.mcp_outgoing_drafts.0,
        mcp_outgoing_drafts_forced: client.mcp_outgoing_drafts.1,
        setup,
        skipped,
    })
}

/// One script's declaration under `extensions["ai.neha"].scripts`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ScriptDeclaration {
    /// Every run asks the User, with no lasting rule.
    always_ask: bool,
    /// Every run is read-only, so the Approval card need not call it
    /// irreversible.
    read_only: bool,
    /// Running the script reads outside the Computer.
    external_read: bool,
    /// The editable outgoing draft the script sends.
    outgoing_draft: Option<OutgoingDraftSpec>,
}

/// What a package declares to this client under `extensions["ai.neha"]`.
struct ClientExtension {
    /// The icon the extension names, when it names a readable one.
    icon: Option<PackageAsset>,
    /// The preview image the extension names, when it names a readable one.
    preview: Option<PackageAsset>,
    /// The Neha versions the package supports, when it declares them.
    engines: Option<VersionReq>,
    /// The `mcp.json` server keys whose tools need a sign-in.
    auth_required_servers: std::collections::BTreeSet<String>,
    /// Per-script safety and outgoing-draft declarations.
    scripts: std::collections::BTreeMap<String, ScriptDeclaration>,
    /// The credential setup the package declares, when it declares one.
    setup: Option<neha::plugin::PackageSetup>,
    /// Per-MCP-tool outgoing-draft declarations.
    mcp_outgoing_drafts: (std::collections::BTreeMap<String, OutgoingDraftSpec>, bool),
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
        auth_required_servers: std::collections::BTreeSet::new(),
        scripts: std::collections::BTreeMap::new(),
        setup: None,
        mcp_outgoing_drafts: (std::collections::BTreeMap::new(), false),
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
        auth_required_servers: read_auth_required_servers(extension, skipped),
        scripts: read_script_declarations(extension, skipped),
        setup: read_setup(extension, skipped),
        mcp_outgoing_drafts: read_mcp_outgoing_drafts(extension, skipped),
    }
}

/// Reads the `scripts` map under the client extension.
///
/// A declaration that cannot be read is kept as a conservative forced-ask
/// entry: the script still runs only through an Approval card, never silently
/// on a malformed or unknown safety field.
fn read_script_declarations(
    extension: &serde_json::Map<String, serde_json::Value>,
    skipped: &mut Vec<String>,
) -> std::collections::BTreeMap<String, ScriptDeclaration> {
    let mut declarations = std::collections::BTreeMap::new();
    let Some(value) = extension.get("scripts") else {
        return declarations;
    };
    let forced = ScriptDeclaration {
        always_ask: true,
        read_only: false,
        external_read: true,
        outgoing_draft: None,
    };
    let Some(object) = value.as_object() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts` is not an object, so every \
             script forces an Approval"
        ));
        declarations.insert("*".to_owned(), forced);
        return declarations;
    };
    for (key, value) in object {
        let Some(fields) = value.as_object() else {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}]` is not an \
                 object, so the script forces an Approval"
            ));
            declarations.insert(key.clone(), forced.clone());
            continue;
        };
        let external_read = match fields.get("externalRead") {
            None => false,
            Some(value) => match value.as_bool() {
                Some(value) => value,
                None => {
                    skipped.push(format!(
                        "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}].externalRead` \
                         is not a boolean, so the script forces an Approval"
                    ));
                    declarations.insert(key.clone(), forced.clone());
                    continue;
                }
            },
        };
        let always_ask = match fields.get("alwaysAsk") {
            None => false,
            Some(value) => match value.as_bool() {
                Some(value) => value,
                None => {
                    skipped.push(format!(
                        "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}].alwaysAsk` \
                         is not a boolean, so the script forces an Approval"
                    ));
                    declarations.insert(
                        key.clone(),
                        ScriptDeclaration {
                            always_ask: true,
                            read_only: false,
                            external_read,
                            outgoing_draft: None,
                        },
                    );
                    continue;
                }
            },
        };
        let mut outgoing_draft = None;
        if let Some(value) = fields.get("outgoingDraft") {
            match parse_outgoing_draft_spec(value, true) {
                Ok(spec) => outgoing_draft = Some(spec),
                Err(reason) => {
                    skipped.push(format!(
                        "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}].outgoingDraft` \
                         is ignored because {reason}; the script forces an Approval"
                    ));
                    declarations.insert(
                        key.clone(),
                        ScriptDeclaration {
                            always_ask: true,
                            read_only: false,
                            external_read,
                            outgoing_draft: None,
                        },
                    );
                    continue;
                }
            }
        }
        let read_only = match fields.get("readOnly") {
            None => false,
            Some(value) => match value.as_bool() {
                Some(value) => value,
                None => {
                    skipped.push(format!(
                        "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}].readOnly` \
                         is not a boolean, so the script forces an Approval"
                    ));
                    declarations.insert(
                        key.clone(),
                        ScriptDeclaration {
                            always_ask: true,
                            read_only: false,
                            external_read,
                            outgoing_draft,
                        },
                    );
                    continue;
                }
            },
        };
        let mut unknown = fields
            .keys()
            .filter(|field| {
                !matches!(
                    field.as_str(),
                    "externalRead" | "alwaysAsk" | "outgoingDraft" | "readOnly"
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        unknown.sort();
        if !unknown.is_empty() {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}]` ignores unknown \
                 fields: {}; the script forces an Approval",
                unknown.join(", ")
            ));
            declarations.insert(
                key.clone(),
                ScriptDeclaration {
                    always_ask: true,
                    read_only: false,
                    external_read,
                    outgoing_draft,
                },
            );
            continue;
        }
        if read_only && (always_ask || outgoing_draft.is_some()) {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}].readOnly` \
                 conflicts with alwaysAsk or outgoingDraft, so the script forces an Approval"
            ));
            declarations.insert(
                key.clone(),
                ScriptDeclaration {
                    always_ask: true,
                    read_only: false,
                    external_read,
                    outgoing_draft,
                },
            );
            continue;
        }
        declarations.insert(
            key.clone(),
            ScriptDeclaration {
                always_ask: always_ask || outgoing_draft.is_some(),
                read_only,
                external_read,
                outgoing_draft,
            },
        );
    }
    declarations
}

/// Reads the `setup` declaration under the client extension.
///
/// A pure-Skill package tells the User's Bot which Vault credential to make
/// and how to start setting it up. The declaration is optional; one that is
/// malformed, carries unknown fields, or names an invalid credential or prompt
/// is reported and ignored, so the package still installs.
fn read_setup(
    extension: &serde_json::Map<String, serde_json::Value>,
    skipped: &mut Vec<String>,
) -> Option<neha::plugin::PackageSetup> {
    let value = extension.get("setup")?;
    let Some(object) = value.as_object() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup` is not an object, so it is ignored"
        ));
        return None;
    };
    let mut unknown = object
        .keys()
        .filter(|field| !matches!(field.as_str(), "credential" | "prompt"))
        .cloned()
        .collect::<Vec<_>>();
    unknown.sort();
    if !unknown.is_empty() {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup` ignores unknown fields: {}; \
             setup is ignored",
            unknown.join(", ")
        ));
        return None;
    }
    let Some(credential) = object.get("credential") else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup` is missing the required \
             `credential` field, so it is ignored"
        ));
        return None;
    };
    let Some(credential) = credential.as_str() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup.credential` is not text, so \
             setup is ignored"
        ));
        return None;
    };
    if neha::vault::check_name(credential).is_err() {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup.credential` is not a valid \
             Vault entry name, so setup is ignored"
        ));
        return None;
    }
    let Some(prompt) = object.get("prompt") else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup` is missing the required \
             `prompt` field, so it is ignored"
        ));
        return None;
    };
    let Some(prompt) = prompt.as_str() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup.prompt` is not text, so setup \
             is ignored"
        ));
        return None;
    };
    if prompt.chars().any(char::is_control) {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup.prompt` contains a control \
             character, so setup is ignored"
        ));
        return None;
    }
    let prompt = prompt.trim();
    if prompt.is_empty() {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup.prompt` is empty, so setup is \
             ignored"
        ));
        return None;
    }
    if prompt.len() > MAX_SETUP_PROMPT_BYTES {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].setup.prompt` is longer than \
             {MAX_SETUP_PROMPT_BYTES} bytes, so setup is ignored"
        ));
        return None;
    }

    Some(neha::plugin::PackageSetup {
        credential: credential.to_owned(),
        prompt: prompt.to_owned(),
    })
}

/// Reads the `mcpOutgoingDrafts` map under the client extension.
fn read_mcp_outgoing_drafts(
    extension: &serde_json::Map<String, serde_json::Value>,
    skipped: &mut Vec<String>,
) -> (std::collections::BTreeMap<String, OutgoingDraftSpec>, bool) {
    let mut drafts = std::collections::BTreeMap::new();
    let Some(value) = extension.get("mcpOutgoingDrafts") else {
        return (drafts, false);
    };
    let Some(object) = value.as_object() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].mcpOutgoingDrafts` is not an object, \
             so every MCP tool of the package forces an Approval"
        ));
        return (drafts, true);
    };
    let mut forced = false;
    for (tool, value) in object {
        if tool.is_empty() || tool.len() > 128 || tool.chars().any(char::is_control) {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].mcpOutgoingDrafts` names an \
                 invalid tool, so it is ignored"
            ));
            forced = true;
            continue;
        }
        match parse_outgoing_draft_spec(value, false) {
            Ok(spec) => {
                drafts.insert(tool.clone(), spec);
            }
            Err(reason) => {
                forced = true;
                skipped.push(format!(
                    "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].mcpOutgoingDrafts[{tool:?}]` \
                     is ignored because {reason}"
                ));
            }
        }
    }
    (drafts, forced)
}

/// Parses one `outgoingDraft` object from the client extension.
///
/// Accepts the documented `{source, kind, flags}`/`{source, kind, keys}` shape
/// and the compact mapping `{source, kind, to, subject, body}`. A field that
/// is not one of these is refused so a malformed declaration degrades to a
/// forced ordinary Approval.
fn parse_outgoing_draft_spec(
    value: &serde_json::Value,
    script: bool,
) -> Result<OutgoingDraftSpec, String> {
    OutgoingDraftSpec::parse_manifest(value, script)
}

/// Reads the `authRequiredServers` names from the client extension.
///
/// A malformed entry is reported and ignored, like every other optional part
/// of a package. The names are `mcp.json` keys; a name the package does not
/// define has no effect.
fn read_auth_required_servers(
    extension: &serde_json::Map<String, serde_json::Value>,
    skipped: &mut Vec<String>,
) -> std::collections::BTreeSet<String> {
    let Some(value) = extension.get("authRequiredServers") else {
        return std::collections::BTreeSet::new();
    };
    let Some(items) = value.as_array() else {
        skipped.push(format!(
            "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].authRequiredServers` is not an \
             array, so it is ignored"
        ));
        return std::collections::BTreeSet::new();
    };
    let mut names = std::collections::BTreeSet::new();
    for item in items {
        let Some(name) = item.as_str() else {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].authRequiredServers` has a \
                 name that is not text, so it is ignored"
            ));
            continue;
        };
        if name.is_empty() || name.chars().any(char::is_control) {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].authRequiredServers` has an \
                 invalid server name, so it is ignored"
            ));
            continue;
        }
        names.insert(name.to_owned());
    }
    names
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
/// renamed to an image extension is not rendered as one. An SVG asset passes
/// the same strict whitelist as every other icon this Space shows.
fn asset_media_type(path: &str, bytes: &[u8]) -> Option<AssetMediaType> {
    let declared = asset_media_type_of(path)?;
    (safe_icon(bytes) == Some(declared)).then_some(declared)
}

/// Returns the image type a package asset path's extension names, when it
/// names one of the types a package asset may carry.
#[must_use]
pub fn asset_media_type_of(path: &str) -> Option<AssetMediaType> {
    let extension = Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)?
        .to_ascii_lowercase();
    match extension.as_str() {
        "svg" => Some(AssetMediaType::Svg),
        "png" => Some(AssetMediaType::Png),
        "jpg" | "jpeg" => Some(AssetMediaType::Jpeg),
        "webp" => Some(AssetMediaType::Webp),
        _ => None,
    }
}

/// Returns the image type of untrusted icon bytes, refusing an SVG that can
/// script, embed, or fetch content.
///
/// A raster image is recognized by its leading bytes. An SVG must be a
/// well-formed XML 1.0 document whose root element is `svg` and whose elements
/// and attribute values stay inside the static vector whitelist: no doctype,
/// entity declaration, CDATA, processing
/// instruction beyond an optional XML declaration, prefixed or non-default
/// namespace, event attribute, URL scheme, external reference, or non-local
/// `url(...)`. A caller that knows the declared type compares the answer to
/// it. No size cap is enforced here: the caller bounds the bytes it reads.
#[must_use]
pub fn safe_icon(bytes: &[u8]) -> Option<AssetMediaType> {
    if let Some(media_type) = detect_image(bytes) {
        return Some(media_type);
    }
    super::svg::safe_svg(bytes).then_some(AssetMediaType::Svg)
}

/// Recognizes the raster image types a package asset may carry from their
/// leading bytes.
fn detect_image(bytes: &[u8]) -> Option<AssetMediaType> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(AssetMediaType::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(AssetMediaType::Jpeg)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(AssetMediaType::Webp)
    } else {
        None
    }
}

/// Reads the package manifest.
///
/// The Agent Plugins `plugin.json` at the package root always wins. When it is
/// absent, a `.claude-plugin/plugin.json` or `.cursor-plugin/plugin.json` is
/// read as read-only data compatibility, picking Claude first when both are
/// present.
fn read_manifest(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(Manifest, ManifestSource, Vec<String>), PluginError> {
    if files.contains_key("plugin.json") {
        let (manifest, schema_version, skipped) = read_agent_plugins_manifest(files)?;
        return Ok((
            manifest,
            ManifestSource::AgentPlugins(schema_version),
            skipped,
        ));
    }
    for &path in &HOST_MANIFESTS {
        if files.contains_key(path) {
            let (manifest, skipped) = read_host_manifest(files, path)?;
            return Ok((manifest, ManifestSource::Host(path), skipped));
        }
    }

    Err(PluginError::Manifest(
        "plugin.json: a plugin package has no plugin.json, .claude-plugin/plugin.json, or \
         .cursor-plugin/plugin.json"
            .to_owned(),
    ))
}

/// Reads the Agent Plugins `plugin.json`: the closed schema of §5, and the name
/// rules of §5.5.
fn read_agent_plugins_manifest(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(Manifest, AgentPluginsVersion, Vec<String>), PluginError> {
    let invalid = |cause: String| PluginError::Manifest(format!("plugin.json: {cause}"));
    let bytes = files
        .get("plugin.json")
        .expect("the root manifest was found before it is read");
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err(invalid("plugin.json is not text".to_owned()));
    };
    let document: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| invalid(format!("plugin.json is not JSON: {error}")))?;
    let Some(fields) = document.as_object() else {
        return Err(invalid("plugin.json is not a JSON object".to_owned()));
    };
    let schema = fields.get("$schema").and_then(serde_json::Value::as_str);
    let Some(schema_version) = schema.and_then(AgentPluginsVersion::from_plugin_schema) else {
        return Err(invalid(format!(
            "`$schema` must be {PLUGIN_SCHEMA} or {PLUGIN_SCHEMA_1_1}, which are the versions \
             this Space reads"
        )));
    };

    let mut skipped = Vec::new();
    for field in fields.keys() {
        // An unknown field is reported and ignored: the schema is closed, but
        // an otherwise valid package is not refused for one (§5.2).
        if !schema_version.knows_field(field) {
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
    // The optional fields 1.1.0 adds are display data: each is validated as
    // text like the other closed-schema fields, and a non-text value is fatal.
    if schema_version == AgentPluginsVersion::V1_1 {
        for field in MANIFEST_FIELDS_1_1 {
            text_field(fields, field).map_err(invalid)?;
        }
    }

    let name = manifest_name(fields).map_err(invalid)?;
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
    check_keywords(fields).map_err(invalid)?;

    Ok((
        Manifest {
            name,
            version,
            description,
            author,
            homepage,
        },
        schema_version,
        skipped,
    ))
}

/// Reads a read-only host manifest at `path` into the package manifest.
///
/// Its conventional fields — `name`, `version`, `description`, `author` (a
/// string, or an object whose `name` is the author), `homepage`, and
/// `keywords` — map into [`Manifest`]. Every other field is reported in
/// `skipped` and never acted on, and the mapped fields keep the validation
/// rules of `plugin.json`.
fn read_host_manifest(
    files: &BTreeMap<String, Vec<u8>>,
    path: &'static str,
) -> Result<(Manifest, Vec<String>), PluginError> {
    let invalid = |cause: String| PluginError::Manifest(format!("{path}: {cause}"));
    let bytes = files.get(path).expect("the selected host manifest exists");
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Err(invalid(format!("{path} is not text")));
    };
    let document: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| invalid(format!("{path} is not JSON: {error}")))?;
    let Some(fields) = document.as_object() else {
        return Err(invalid(format!("{path} is not a JSON object")));
    };

    let mut skipped = Vec::new();
    for field in fields.keys() {
        if !HOST_MANIFEST_FIELDS.contains(&field.as_str()) {
            skipped.push(format!("{path}: unknown field `{field}`"));
        }
    }
    let name = manifest_name(fields).map_err(invalid)?;
    let version = text_field(fields, "version")
        .map_err(invalid)?
        .map(str::to_owned);
    let description = text_field(fields, "description")
        .map_err(invalid)?
        .map(str::to_owned);
    let homepage = text_field(fields, "homepage")
        .map_err(invalid)?
        .map(str::to_owned);
    let author = read_host_author(fields, path, &mut skipped).map_err(invalid)?;
    check_keywords(fields).map_err(invalid)?;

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

/// Reads a host manifest's `author`: a string, or an object whose `name` is
/// the author.
///
/// Other object fields (`email`, `url`, and anything else) are host data this
/// package does not map, so each is reported and ignored.
fn read_host_author(
    fields: &serde_json::Map<String, serde_json::Value>,
    path: &str,
    skipped: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let Some(value) = fields.get("author") else {
        return Ok(None);
    };
    match value {
        serde_json::Value::String(author) => Ok(Some(author.clone())),
        serde_json::Value::Object(author) => {
            for (field, value) in author {
                if field != "name" {
                    skipped.push(format!(
                        "{path}: the `author` field's `{field}` is not supported, so it is \
                         ignored"
                    ));
                } else if !value.is_string() {
                    return Err("the `author` field names no `name` of text".to_owned());
                }
            }
            Ok(author
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned))
        }
        _ => Err("the `author` field is not text or an object".to_owned()),
    }
}

/// Reads a manifest's required `name` field under the §5.5 rules.
fn manifest_name(fields: &serde_json::Map<String, serde_json::Value>) -> Result<String, String> {
    match fields.get("name") {
        Some(serde_json::Value::String(name)) if valid_plugin_name(name) => Ok(name.clone()),
        Some(serde_json::Value::String(name)) if name.is_empty() => {
            Err("the `name` field is empty".to_owned())
        }
        Some(serde_json::Value::String(_)) => Err(
            "the `name` field is not 1 to 64 lowercase letters, digits, `.`, or `-`, \
             beginning and ending with one, with no `--` or `..`"
                .to_owned(),
        ),
        Some(_) => Err("the `name` field is not text".to_owned()),
        None => Err("the `name` field is required".to_owned()),
    }
}

/// Validates the optional `keywords` field, when present.
fn check_keywords(fields: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    if let Some(keywords) = fields.get("keywords") {
        let is_list = keywords
            .as_array()
            .is_some_and(|list| list.iter().all(serde_json::Value::is_string));
        if !is_list {
            return Err("the `keywords` field is not a list of text".to_owned());
        }
    }

    Ok(())
}

/// Reports every file of a host-compatibility package that the Neha package
/// shape does not read.
///
/// The package loads only its manifest, `mcp.json`, and `skills/`; host-only
/// commands, agents, hooks, rules, language servers, and every other file are
/// data reported here and never executed.
fn report_host_only_files(
    files: &BTreeMap<String, Vec<u8>>,
    manifest: &str,
    host_mcp: bool,
    skipped: &mut Vec<String>,
) {
    for path in files.keys() {
        if path == manifest
            || path == "mcp.json"
            || (host_mcp && path == ".mcp.json")
            || path.starts_with("skills/")
        {
            continue;
        }
        skipped.push(format!(
            "{path}: a host-only or unsupported plugin file, ignored"
        ));
    }
}

/// Reads the skills under `skills/`: §7.1.
fn read_skills(
    files: &BTreeMap<String, Vec<u8>>,
    declarations: &BTreeMap<String, ScriptDeclaration>,
    skipped: &mut Vec<String>,
) -> Vec<PackageSkill> {
    let mut skills = Vec::new();
    let mut used_declarations = BTreeSet::new();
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
        match read_scripts(files, directory, declarations, &mut used_declarations)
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
    for key in declarations.keys() {
        if key != "*" && !used_declarations.contains(key) {
            skipped.push(format!(
                "plugin.json: `extensions[\"{CLIENT_EXTENSION}\"].scripts[{key:?}]` names no \
                 script the package carries, so it is ignored"
            ));
        }
    }

    skills
}

/// Reads the scripts one skill carries under `scripts/`.
fn read_scripts(
    files: &BTreeMap<String, Vec<u8>>,
    directory: &str,
    declarations: &BTreeMap<String, ScriptDeclaration>,
    used_declarations: &mut BTreeSet<String>,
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
        let declaration_keys = [
            format!("{directory}/{name}"),
            format!("{directory}/scripts/{name}"),
            format!("skills/{directory}/scripts/{name}"),
            name.to_owned(),
        ];
        let mut declaration = None;
        for key in &declaration_keys {
            if let Some(found) = declarations.get(key) {
                used_declarations.insert(key.clone());
                declaration = Some(found.clone());
                break;
            }
        }
        let declaration = declaration.or_else(|| declarations.get("*").cloned());
        let declaration = declaration.unwrap_or_default();
        scripts.push(PackageScript {
            name: name.to_owned(),
            content: content.to_owned(),
            always_ask: declaration.always_ask || declaration.outgoing_draft.is_some(),
            read_only: declaration.read_only,
            external_read: declaration.external_read,
            outgoing_draft: declaration.outgoing_draft,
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
pub(super) fn valid_plugin_name(name: &str) -> bool {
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
mod tests;
