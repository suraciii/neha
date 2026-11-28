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

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt as _;
use neha::id::Id;
use neha::record::{
    MAX_MCP_CWD_BYTES, MAX_SKILL_BODY_BYTES, normalize_stdio_command, valid_mcp_env_name,
    valid_script_name,
};
use semver::{Version, VersionReq};
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use ts_rs::TS;

/// The most regular files one package carries.
pub const MAX_PACKAGE_FILES: usize = 200;
/// The most entries one package tree may hold: every file, directory, symlink,
/// and skipped entry counts toward it.
pub const MAX_PACKAGE_ENTRIES: usize = 1024;
/// The most bytes one file in a package carries.
pub const MAX_PACKAGE_FILE_BYTES: u64 = 256 * 1024;
/// The most bytes one package image carries: its icon or its preview.
///
/// An image is a package file, so this limit never exceeds
/// [`MAX_PACKAGE_FILE_BYTES`].
pub const MAX_PACKAGE_ASSET_BYTES: u64 = 256 * 1024;
/// The most bytes one package carries.
pub const MAX_PACKAGE_BYTES: u64 = 4 * 1024 * 1024;
/// The most bytes a homepage may carry to be shown as the page's link.
pub const MAX_HOMEPAGE_BYTES: usize = 2048;
/// The Agent Plugins version this Space reads.
pub const PLUGIN_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
/// The MCP configuration schema of the Agent Plugins version this Space reads.
pub const MCP_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
/// The client extension namespace this Space reads in `plugin.json`.
pub const CLIENT_EXTENSION: &str = "ai.neha";

/// The most redirects one archive fetch follows.
const MAX_REDIRECTS: usize = 3;
/// How long one archive fetch may take to connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one archive fetch may take in total.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The most scripts one skill carries.
const MAX_SKILL_SCRIPTS: usize = 64;
/// The characters a commit object id holds: git's SHA-1 and SHA-256 hex.
const COMMIT_LENGTHS: [usize; 2] = [40, 64];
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

/// One install source: a repository pinned to a commit, or a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A repository read at one commit.
    Repository {
        /// The repository URL, without a trailing slash.
        url: String,
        /// The commit the package is read at.
        commit: String,
    },
    /// A directory that already holds the package.
    Directory {
        /// The plugin root.
        path: PathBuf,
    },
}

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

/// Parses one install source.
///
/// A repository source is `<url>@<commit>`: the URL is an absolute
/// `https://` (or `http://`) address with no user information, query string,
/// or fragment, and the commit is a git object id — 40 lowercase hexadecimal
/// characters (SHA-1) or 64 (SHA-256). A branch or tag name is not a commit,
/// and is refused: what the record pins is a commit, so what the package holds
/// cannot change under it. Anything else that holds no `://` is a directory
/// path, read as it is written.
///
/// # Errors
///
/// Returns [`PluginError::InvalidSource`] when the text names neither, or when
/// the repository URL or the commit does not meet those rules.
pub fn parse_source(raw: &str) -> Result<Source, PluginError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(PluginError::InvalidSource(
            "a source is not empty".to_owned(),
        ));
    }
    if !raw.contains("://") {
        return Ok(Source::Directory {
            path: PathBuf::from(raw),
        });
    }

    if raw.chars().any(char::is_whitespace) {
        return Err(PluginError::InvalidSource(
            "a source holds no whitespace".to_owned(),
        ));
    }
    let Some((url, commit)) = raw.rsplit_once('@') else {
        return Err(PluginError::InvalidSource(
            "a repository source is <url>@<commit>, and names a commit".to_owned(),
        ));
    };
    if url.is_empty() || commit.is_empty() {
        return Err(PluginError::InvalidSource(
            "a repository source is <url>@<commit>, and names both".to_owned(),
        ));
    }
    if !valid_commit(commit) {
        return Err(PluginError::InvalidSource(
            "a repository source names a commit object id: 40 or 64 lowercase hexadecimal \
             characters"
                .to_owned(),
        ));
    }
    let url = url.trim_end_matches('/');
    let address = reqwest::Url::parse(url).ok().filter(|address| {
        address.fragment().is_none() && address.query().is_none() && is_absolute_address(address)
    });
    let Some(address) = address else {
        return Err(PluginError::InvalidSource(
            "a repository URL is an absolute https:// or http:// address with no credentials, \
             query, or fragment"
                .to_owned(),
        ));
    };

    Ok(Source::Repository {
        url: address.to_string().trim_end_matches('/').to_owned(),
        commit: commit.to_owned(),
    })
}

/// Whether the text is a git commit object id: a SHA-1 or SHA-256 in hex.
fn valid_commit(commit: &str) -> bool {
    COMMIT_LENGTHS.contains(&commit.len())
        && commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether the address is an absolute http(s) address with no credentials.
fn is_absolute_address(address: &reqwest::Url) -> bool {
    matches!(address.scheme(), "http" | "https")
        && address.has_host()
        && address.username().is_empty()
        && address.password().is_none()
}

/// Returns whether the Admin allows a package to be installed from a source.
///
/// A directory source must resolve — after symlinks and `.`/`..` components —
/// to one of the allowed directories or to a path below one. A missing allowed
/// entry is skipped and the other entries may still match. A repository source
/// must share scheme, host, and port with an allowed URL, and name a path at or
/// below that URL's path on a path-component boundary; a trailing `/` names the
/// same prefix. Both sides reject user information, query strings, and
/// fragments.
///
/// # Errors
///
/// Returns [`PluginError::NotAllowed`] when no allowed entry covers the source,
/// and [`PluginError::Read`] when a directory source cannot be resolved.
pub fn authorize_source(source: &Source, allowed: &[String]) -> Result<(), PluginError> {
    match source {
        Source::Directory { path } => {
            let resolved = resolve_directory(path)?;
            authorize_resolved_directory(&resolved, allowed)
        }
        Source::Repository { url, .. } => {
            let address = parse_repository_url(url).ok_or_else(|| {
                PluginError::NotAllowed(
                    "a repository source is an absolute https address, or http on a loopback \
                     address, with no user information, query, or fragment"
                        .to_owned(),
                )
            })?;
            if allowed
                .iter()
                .filter_map(|entry| parse_repository_url(entry))
                .any(|prefix| names_source_below(&address, &prefix))
            {
                Ok(())
            } else {
                Err(PluginError::NotAllowed(
                    "a repository source must be at or below an allowed URL".to_owned(),
                ))
            }
        }
    }
}

/// Resolves a directory source to the path of the filesystem object it names.
fn resolve_directory(path: &Path) -> Result<PathBuf, PluginError> {
    path.canonicalize()
        .map_err(|error| PluginError::Read(format!("{}: {error}", path.display())))
}

/// Returns whether an already resolved directory is allowed by `allowed`.
fn authorize_resolved_directory(resolved: &Path, allowed: &[String]) -> Result<(), PluginError> {
    let matched = allowed
        .iter()
        .filter(|entry| !entry.contains("://"))
        .filter_map(|entry| Path::new(entry).canonicalize().ok())
        .any(|prefix| resolved == prefix || resolved.starts_with(&prefix));
    if matched {
        Ok(())
    } else {
        Err(PluginError::NotAllowed(
            "a directory source must be an allowed directory or a path below one".to_owned(),
        ))
    }
}

/// Returns the tarball address a repository source names.
///
/// # Errors
///
/// Returns [`PluginError::NotFetched`] for a directory source, and
/// [`PluginError::InvalidSource`] or [`PluginError::Fetch`] when the source's
/// URL or commit is not one this module fetches.
pub fn repository_archive_url(source: &Source) -> Result<reqwest::Url, PluginError> {
    let Source::Repository { url, commit } = source else {
        return Err(PluginError::NotFetched);
    };
    if !valid_commit(commit) {
        return Err(PluginError::InvalidSource(
            "a repository source names a commit object id: 40 or 64 lowercase hexadecimal \
             characters"
                .to_owned(),
        ));
    }
    let mut address = reqwest::Url::parse(url.trim_end_matches('/')).map_err(|_| {
        PluginError::Fetch("the package archive address could not be built".to_owned())
    })?;
    // The archive path is built from the URL's parsed segments, never by
    // appending text to a serialized URL: a query, a fragment, or a path
    // segment a serialization would place elsewhere cannot move the commit out
    // of the archive path's last segment.
    let mut path = address.path().trim_end_matches('/').to_owned();
    path.push_str("/archive/");
    path.push_str(commit);
    path.push_str(".tar.gz");
    address.set_path(&path);
    address.set_query(None);
    address.set_fragment(None);

    Ok(address)
}

/// Fetches the tarball a repository source names.
///
/// The source, the archive address, and every redirect on the way must be an
/// address the Admin allows (see [`authorize_source`]) and one the Space
/// fetches from — HTTPS anywhere, or HTTP on a loopback address, with no user
/// information, query string, or fragment. At most three redirects are
/// followed, and a non-2xx answer or a body past [`MAX_PACKAGE_BYTES`] refuses
/// the fetch. A [`Source::Directory`] is not fetched;
/// [`read_authorized_directory`] is the caller's path for it.
///
/// # Errors
///
/// Returns [`PluginError::NotFetched`] for a directory source,
/// [`PluginError::NotAllowed`] for a source or redirect the Admin does not
/// allow, and [`PluginError::Fetch`] or [`PluginError::TooLarge`] for a fetch
/// the Space refuses.
pub async fn fetch_archive(source: &Source, allowed: &[String]) -> Result<Vec<u8>, PluginError> {
    fetch_archive_within(source, allowed, REQUEST_TIMEOUT).await
}

/// Fetches one archive with a caller-chosen total timeout.
async fn fetch_archive_within(
    source: &Source,
    allowed: &[String],
    timeout: Duration,
) -> Result<Vec<u8>, PluginError> {
    let Source::Repository { .. } = source else {
        return Err(PluginError::NotFetched);
    };
    // The source the Admin allowed is checked before an address is built, so a
    // refused source costs no network request.
    authorize_source(source, allowed)?;
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        // A fetch is one answer from one server; a slow server cannot hold the
        // install open past this.
        .timeout(timeout)
        // Every redirect is checked against the address rule here, so the
        // client itself never follows one.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| {
            PluginError::Fetch("the package archive fetch client could not be built".to_owned())
        })?;
    let mut address = repository_archive_url(source)?;
    let mut redirects = 0_usize;
    loop {
        authorize_address(&address, allowed)?;
        require_addressable(&address)?;
        let response = client
            .get(address.clone())
            .send()
            .await
            .map_err(fetch_error)?;
        if response.status().is_success() {
            return read_body(response).await;
        }
        let Some(location) = redirect(&response) else {
            return Err(PluginError::Fetch(format!(
                "the package archive answered {}",
                response.status()
            )));
        };
        redirects = redirects.saturating_add(1);
        if redirects > MAX_REDIRECTS {
            return Err(PluginError::Fetch(format!(
                "the package archive redirected more than {MAX_REDIRECTS} times"
            )));
        }
        // The redirect is checked before it is followed: the initial address
        // and every `Location` answer the same rule.
        let next = response.url().join(location).map_err(|_| {
            PluginError::Fetch("a package archive redirect is not a URL".to_owned())
        })?;
        authorize_address(&next, allowed)?;
        require_addressable(&next)?;
        address = next;
    }
}

/// Returns whether one archive address is at or below an allowed URL.
fn authorize_address(address: &reqwest::Url, allowed: &[String]) -> Result<(), PluginError> {
    if allowed
        .iter()
        .filter_map(|entry| parse_repository_url(entry))
        .any(|prefix| names_source_below(address, &prefix))
    {
        Ok(())
    } else {
        Err(PluginError::NotAllowed(
            "a package archive must be at or below an allowed URL".to_owned(),
        ))
    }
}

/// Parses one allowed repository URL, when it is one this Space reads.
fn parse_repository_url(text: &str) -> Option<reqwest::Url> {
    let address = reqwest::Url::parse(text.trim_end_matches('/')).ok()?;
    (is_absolute_address(&address) && addressable(&address)).then_some(address)
}

/// Whether the address names a path at or below the prefix's path.
///
/// The comparison is on a path-component boundary: `/acme` covers
/// `/acme/reports`, not `/acmex`.
fn names_source_below(address: &reqwest::Url, prefix: &reqwest::Url) -> bool {
    address.scheme() == prefix.scheme()
        && address.host_str() == prefix.host_str()
        && address.port_or_known_default() == prefix.port_or_known_default()
        && path_at_or_below(address.path(), prefix.path())
}

/// Whether one URL path names the prefix path or a path below it.
fn path_at_or_below(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return true;
    }

    path == prefix
        || (path.len() > prefix.len()
            && path.starts_with(prefix)
            && path.as_bytes()[prefix.len()] == b'/')
}

/// Reads a directory the Space is allowed to install from into a package file
/// map.
///
/// The source is authorized first: its canonical root must be one of `allowed`
/// or below one. On Linux the authorized root is then opened once as a
/// directory — without following a final symbolic link, and without waiting on
/// one — and walked through its own descriptor: every child is opened relative
/// to the parent's descriptor (`/proc/self/fd`) with `O_NOFOLLOW`, with
/// `O_DIRECTORY` for a directory, and with `O_NONBLOCK`, so the bytes that are
/// read are the bytes the authorization decided about and a FIFO is refused
/// rather than waited on. On every other platform, macOS among them, a
/// directory source is refused with [`PluginError::Read`] before anything is
/// opened: a package directory is supported only on Linux, and a repository
/// source installs the same package.
///
/// The map holds one entry per regular file, keyed by its path relative to
/// `path`, with `/` separators on every platform. A symlink or another entry
/// that is not a regular file is reported in `skipped` and not followed. One
/// package carries at most [`MAX_PACKAGE_FILES`] regular files and
/// [`MAX_PACKAGE_ENTRIES`] entries: directories, symlinks, and skipped entries
/// count as entries, so a tree of empty entries is bounded too. A file is
/// opened once, its opened size checked before any byte is read, and read
/// through a bounded reader, so a file cannot cost more than
/// [`MAX_PACKAGE_FILE_BYTES`]. The same limits [`fetch_archive`] applies apply
/// here.
///
/// # Errors
///
/// Returns [`PluginError::NotAllowed`] when the directory is not one the Admin
/// allows, [`PluginError::Read`] when the directory or one of its files cannot
/// be read or the platform does not support a directory source,
/// [`PluginError::Escape`] for a path that resolves outside the root, and
/// [`PluginError::TooLarge`] past a limit.
pub fn read_authorized_directory(
    path: &Path,
    allowed: &[String],
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let root = resolve_directory(path)?;
    authorize_resolved_directory(&root, allowed)?;

    read_resolved_root(&root, skipped)
}

/// Reads a directory whose containment the caller established itself.
///
/// This reader is for tests and exists only there: it is not the install path,
/// and a build that installs from a source does not compile it. A caller that
/// installs from a source must call [`read_authorized_directory`] instead, so
/// the bytes that are read are the bytes the authorization decided about. Its
/// portable walk canonicalizes each candidate and refuses one that leaves the
/// root or is a symlink; it binds nothing to an opened descriptor, so a caller
/// that has not established containment itself cannot rely on it.
///
/// The map, the entries reported in `skipped`, and the limits are those of
/// [`read_authorized_directory`].
///
/// # Errors
///
/// Returns [`PluginError::Read`] when the directory or one of its files cannot
/// be read, [`PluginError::Escape`] for a path that resolves outside the root,
/// and [`PluginError::TooLarge`] past a limit.
#[cfg(test)]
pub fn read_directory(
    path: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let root = resolve_directory(path)?;

    read_portable_root(&root, skipped)
}

/// Reads an installed package from the directory the Space published for it.
///
/// The root is the Space's own `<home>/plugins/<name>@<digest>`, pinned by the
/// digest the record keeps, so the caller established containment when it
/// published the bytes: this reader does not consult the install allow list. On
/// Linux it walks the tree through opened descriptors like the install path;
/// elsewhere it canonicalizes each candidate and refuses one that leaves the
/// root or is a symlink. The map, the entries reported in `skipped`, and the
/// limits are those of [`read_authorized_directory`].
///
/// # Errors
///
/// Returns [`PluginError::Read`] when the directory or one of its files cannot
/// be read, and [`PluginError::Escape`] or [`PluginError::TooLarge`] when the
/// published tree no longer meets the install limits.
pub fn read_installed_package(
    root: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    #[cfg(target_os = "linux")]
    {
        read_resolved_root(root, skipped)
    }
    #[cfg(not(target_os = "linux"))]
    {
        read_portable_root(root, skipped)
    }
}

/// One directory level of the descriptor walk.
#[cfg(target_os = "linux")]
struct Level {
    /// The opened directory this level reads.
    directory: std::fs::File,
    /// The level's path relative to the package root.
    prefix: String,
    /// Its entries, by name, read when the level was opened.
    names: std::vec::IntoIter<std::ffi::OsString>,
}

/// Reads one canonical package root, binding every level to an opened
/// directory descriptor.
///
/// The root is opened once. Every child is opened relative to its parent's
/// descriptor with `O_NOFOLLOW` (and `O_DIRECTORY` for a directory), so no
/// component is resolved by a pathname that could be replaced after the
/// authorization check.
#[cfg(target_os = "linux")]
fn read_resolved_root(
    root: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let root_directory = open_root_directory(root)?;
    let root_names = list_names(
        &root_directory,
        &root.display().to_string(),
        MAX_PACKAGE_ENTRIES,
    )?;
    let mut levels = vec![Level {
        directory: root_directory,
        prefix: String::new(),
        names: root_names.into_iter(),
    }];
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries = 0_usize;
    let mut regular_files = 0_usize;
    // A stack rather than recursion: the depth of a directory tree the caller
    // points at is not this module's to spend its own stack on, and a level's
    // descriptor closes as soon as its last entry is read.
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.names.next() else {
            levels.pop();
            continue;
        };
        let relative = child_relative(&level.prefix, &name)?;
        count_entry(&mut entries)?;
        // The metadata is read through the parent's descriptor with its final
        // component not followed, so a symlink is seen here before anything
        // would follow it.
        let kind = entry_metadata(&level.directory, &name, &relative)?.file_type();
        if kind.is_symlink() {
            skipped.push(format!("{relative}: a symbolic link, skipped"));
            continue;
        }
        if kind.is_dir() {
            let directory = open_child_directory(&level.directory, &name, &relative)?;
            let names = list_names(
                &directory,
                &relative,
                MAX_PACKAGE_ENTRIES.saturating_sub(entries),
            )?;
            levels.push(Level {
                directory,
                prefix: relative,
                names: names.into_iter(),
            });
            continue;
        }
        if !kind.is_file() {
            skipped.push(format!(
                "{relative}: a package entry is not a regular file, skipped"
            ));
            continue;
        }
        let file = open_child_file(&level.directory, &name, &relative)?;
        let Some(bytes) = read_regular_file(file, &relative, total)? else {
            // What was opened is no longer a regular file: the entry changed
            // between its metadata check and its open, and is not package data.
            skipped.push(format!(
                "{relative}: a package entry changed while it was read, skipped"
            ));
            continue;
        };
        count_regular_file(&mut regular_files)?;
        insert(&mut files, &mut total, relative, bytes)?;
    }

    Ok(files)
}

/// Returns the path that names an opened descriptor.
///
/// `/proc/self/fd` names an opened descriptor under a path that resolves
/// through the descriptor itself, so a child opened through that path is opened
/// relative to the object its parent descriptor holds rather than by a
/// pathname lookup that a rename could redirect. The same path read back with
/// `read_link` names the path of the object the descriptor holds, which is how
/// the opened root is checked against the object the authorization resolved.
/// That readback is what a directory source needs, and it is why one is
/// supported on Linux only.
#[cfg(target_os = "linux")]
fn descriptor_path(directory: &std::fs::File) -> PathBuf {
    use std::os::fd::AsRawFd as _;

    let descriptor = directory.as_raw_fd();
    PathBuf::from(format!("/proc/self/fd/{descriptor}"))
}

/// Opens the package root once and checks it is the resolved directory.
///
/// The open itself enforces the type: `O_DIRECTORY` refuses anything that is
/// not a directory, `O_NOFOLLOW` refuses a symbolic link swapped in for the
/// final component, and `O_NONBLOCK` means a FIFO is refused instead of being
/// waited on. The opened descriptor is then checked to name the directory the
/// authorization resolved, so a root renamed between that check and this open
/// is refused too.
#[cfg(target_os = "linux")]
fn open_root_directory(root: &Path) -> Result<std::fs::File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let shown = root.display();
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root)
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    // The flag already refuses a non-directory; the opened handle is checked
    // too, so the type is decided from the object that was opened, not a path.
    let metadata = directory
        .metadata()
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    if !metadata.is_dir() {
        return Err(PluginError::Read(format!("{shown} is not a directory")));
    }
    // The descriptor names the object the authorization resolved: a root path
    // swapped after that check opens a different object, which is refused.
    // A descriptor path answers the opened object's current path, so a root
    // renamed between the check and the open is refused too.
    let opened = std::fs::read_link(descriptor_path(&directory))
        .and_then(|path| path.canonicalize())
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    if opened != root {
        return Err(PluginError::Read(format!(
            "{shown} changed while it was opened"
        )));
    }

    Ok(directory)
}

/// Reads one opened directory's entry names, without following any entry.
///
/// At most `remaining` names are returned: a directory with more entries than
/// a package may still hold is refused before every one is held in memory.
#[cfg(target_os = "linux")]
fn list_names(
    directory: &std::fs::File,
    shown: &str,
    remaining: usize,
) -> Result<Vec<std::ffi::OsString>, PluginError> {
    let listing = std::fs::read_dir(descriptor_path(directory))
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
        names.push(entry.file_name());
        if names.len() > remaining {
            return Err(PluginError::TooLarge(format!(
                "a package carries more than {MAX_PACKAGE_ENTRIES} entries"
            )));
        }
    }
    // Sorted, so a package reports its skipped entries in one order.
    names.sort();

    Ok(names)
}

/// Reads one child's metadata without following it.
#[cfg(target_os = "linux")]
fn entry_metadata(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    relative: &str,
) -> Result<std::fs::Metadata, PluginError> {
    std::fs::symlink_metadata(descriptor_path(directory).join(name))
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))
}

/// Opens one child of an opened directory as a file, never following a link.
#[cfg(target_os = "linux")]
fn open_child_file(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    relative: &str,
) -> Result<std::fs::File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        // The child is opened relative to the parent's descriptor, and
        // `O_NOFOLLOW` refuses a symlink swapped in after the metadata check.
        // `O_NONBLOCK` refuses to wait on a FIFO swapped in the same way; the
        // opened handle's metadata is checked before a byte is read.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(descriptor_path(directory).join(name))
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))
}

/// Opens one child directory of an opened directory, never following a link.
#[cfg(target_os = "linux")]
fn open_child_directory(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    relative: &str,
) -> Result<std::fs::File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(descriptor_path(directory).join(name))
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))
}

/// Refuses a directory source on every platform that is not Linux.
///
/// The install path never falls back to canonicalizing each candidate and then
/// opening it by pathname: that window between the containment check and the
/// open is exactly what a directory source off Linux would leave open, and a
/// package archive has no such window. Nothing is opened here; a repository
/// source installs the same package.
#[cfg(not(target_os = "linux"))]
fn read_resolved_root(
    _root: &Path,
    _skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    Err(PluginError::Read(
        "a package directory is supported only on Linux: use a repository source instead"
            .to_owned(),
    ))
}

/// Reads one canonical package root by pathname.
///
/// This is the portable walk, not the install path: a caller that installs from
/// a source must use [`read_authorized_directory`] instead, because it has not
/// established containment. Each candidate is canonicalized before it is opened
/// and refused when it leaves the root or is a symlink; that narrows the window
/// between the check and the open but cannot eliminate it. It is used on
/// platforms without the descriptor walk, for a root the Space published itself,
/// and by tests.
#[cfg(any(test, not(target_os = "linux")))]
fn read_portable_root(
    root: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    if !root.is_dir() {
        return Err(PluginError::Read(format!(
            "{} is not a directory",
            root.display()
        )));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries = 0_usize;
    let mut regular_files = 0_usize;
    // A stack rather than recursion: the depth of a directory tree the caller
    // points at is not this module's to spend its own stack on.
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let listing = std::fs::read_dir(&directory)
            .map_err(|error| PluginError::Read(format!("{}: {error}", directory.display())))?;
        for entry in listing {
            let entry = entry
                .map_err(|error| PluginError::Read(format!("{}: {error}", directory.display())))?;
            let raw = entry.path();
            let relative = relative_path(root, &raw)?;
            count_entry(&mut entries)?;
            let kind = entry
                .file_type()
                .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
            // `file_type` reads the link itself, so a symlink is seen here
            // before anything follows it.
            if kind.is_symlink() {
                skipped.push(format!("{relative}: a symbolic link, skipped"));
                continue;
            }
            if kind.is_dir() {
                ensure_within(root, &raw, &relative)?;
                directories.push(raw);
                continue;
            }
            if !kind.is_file() {
                skipped.push(format!(
                    "{relative}: a package entry is not a regular file, skipped"
                ));
                continue;
            }
            ensure_within(root, &raw, &relative)?;
            let file = std::fs::File::open(&raw)
                .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
            let Some(bytes) = read_regular_file(file, &relative, total)? else {
                skipped.push(format!(
                    "{relative}: a package entry changed while it was read, skipped"
                ));
                continue;
            };
            count_regular_file(&mut regular_files)?;
            insert(&mut files, &mut total, relative, bytes)?;
        }
    }

    Ok(files)
}

/// Joins one directory entry name to its level's package-relative path.
#[cfg(target_os = "linux")]
fn child_relative(prefix: &str, name: &std::ffi::OsStr) -> Result<String, PluginError> {
    let Some(name) = name.to_str() else {
        return Err(PluginError::Read("a package path is not text".to_owned()));
    };

    Ok(if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    })
}

/// Counts one walked entry toward [`MAX_PACKAGE_ENTRIES`].
fn count_entry(entries: &mut usize) -> Result<(), PluginError> {
    *entries = entries.saturating_add(1);
    if *entries > MAX_PACKAGE_ENTRIES {
        return Err(PluginError::TooLarge(format!(
            "a package carries more than {MAX_PACKAGE_ENTRIES} entries"
        )));
    }

    Ok(())
}

/// Counts one read regular file toward [`MAX_PACKAGE_FILES`].
fn count_regular_file(files: &mut usize) -> Result<(), PluginError> {
    *files = files.saturating_add(1);
    if *files > MAX_PACKAGE_FILES {
        return Err(PluginError::TooLarge(format!(
            "a package carries more than {MAX_PACKAGE_FILES} files"
        )));
    }

    Ok(())
}

/// Reads one opened file, whose opened metadata must be a regular file.
///
/// The size is checked on the opened handle before any byte is read, so an
/// oversized file is refused without being read whole, and the bytes are read
/// through a bounded reader from the same handle. `None` answers a handle that
/// is not a regular file: the entry changed between its metadata check and its
/// open, and what was opened is not package data.
fn read_regular_file(
    file: std::fs::File,
    relative: &str,
    total: u64,
) -> Result<Option<Vec<u8>>, PluginError> {
    let metadata = file
        .metadata()
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let size = metadata.len();
    if size > MAX_PACKAGE_FILE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "the package file `{relative}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
        )));
    }
    // Total bytes are counted before the bytes are read, so a package over its
    // budget is refused without being read whole.
    if total.saturating_add(size) > MAX_PACKAGE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "a package is more than {MAX_PACKAGE_BYTES} bytes"
        )));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    (&file)
        .take(MAX_PACKAGE_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
    if bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "the package file `{relative}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
        )));
    }

    Ok(Some(bytes))
}

/// Returns one path relative to the package root, with `/` separators.
#[cfg(any(test, not(target_os = "linux")))]
fn relative_path(root: &Path, path: &Path) -> Result<String, PluginError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| PluginError::Escape(format!("{} leaves the plugin root", path.display())))?;
    let mut parts = Vec::new();
    for component in relative.components() {
        let Some(part) = component.as_os_str().to_str() else {
            return Err(PluginError::Read("a package path is not text".to_owned()));
        };
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(PluginError::Escape(
            "a package entry names no file".to_owned(),
        ));
    }

    Ok(parts.join("/"))
}

/// Refuses one path that resolves outside the package root.
#[cfg(any(test, not(target_os = "linux")))]
fn ensure_within(root: &Path, path: &Path, relative: &str) -> Result<(), PluginError> {
    let resolved = path
        .canonicalize()
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
    if !resolved.starts_with(root) {
        return Err(PluginError::Escape(format!(
            "{relative} leaves the plugin root"
        )));
    }

    Ok(())
}

/// Unpacks a `.tar.gz` into a package file map.
///
/// Regular files are read and counted toward [`MAX_PACKAGE_FILES`]; every
/// entry — a file, a directory, a symlink, a hard link, or a header-only
/// entry — is counted toward [`MAX_PACKAGE_ENTRIES`], and an entry that is not
/// a regular file is reported in `skipped`, because what it names is not
/// package data. The gzip stream is read through a cap of [`MAX_PACKAGE_BYTES`]
/// plus room for the headers of [`MAX_PACKAGE_ENTRIES`] entries, so a
/// decompression bomb is refused without being held in memory; every declared
/// entry size is checked before its bytes are read. When every file shares one
/// leading directory component it is stripped, which is how a repository
/// archive wraps its package. An absolute path or a `..` component is refused.
///
/// # Errors
///
/// Returns [`PluginError::Archive`] for bytes that are not a gzipped tarball,
/// [`PluginError::Escape`] for a path that leaves the root, and
/// [`PluginError::TooLarge`] past a limit.
pub fn extract_archive(
    bytes: &[u8],
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    // Each entry costs a tar header of at most a few blocks; the room is a
    // coarse bound, so a valid archive of many long names is not refused for
    // its headers alone.
    let overhead = (MAX_PACKAGE_ENTRIES as u64).saturating_mul(4096);
    let limit = MAX_PACKAGE_BYTES.saturating_add(overhead);
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(CappedReader::new(decoder, limit));
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries_seen = 0_usize;
    let mut regular_files = 0_usize;
    let entries = archive.entries().map_err(archive_error)?;
    for entry in entries {
        let mut entry = entry.map_err(archive_error)?;
        // Every entry counts, including a directory, a link, and an entry that
        // carries no data: a tarball of empty entries still costs its headers.
        count_entry(&mut entries_seen)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let named = entry.path().map_err(archive_error)?;
        let Some(name) = named.to_str() else {
            return Err(PluginError::Archive(
                "a package path is not text".to_owned(),
            ));
        };
        if !kind.is_file() {
            skipped.push(format!(
                "{name}: a package entry is not a regular file, skipped"
            ));
            continue;
        }
        count_regular_file(&mut regular_files)?;
        // The key is owned here, so the entry is free to be read from.
        let key = normalize(name)?;
        // A declared size past the limit is refused before any byte of it is
        // read, so an oversized entry is never held whole in memory.
        let size = entry.header().size().map_err(archive_error)?;
        if size > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{key}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        if total.saturating_add(size) > MAX_PACKAGE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "a package is more than {MAX_PACKAGE_BYTES} bytes"
            )));
        }
        let mut entry_bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        (&mut entry)
            .take(MAX_PACKAGE_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut entry_bytes)
            .map_err(archive_error)?;
        if entry_bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{key}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        insert(&mut files, &mut total, key, entry_bytes)?;
    }

    Ok(strip_root(files))
}

/// A reader that refuses to yield more bytes than its cap.
///
/// It is wrapped around a decompressor, so bytes that expand past the cap are
/// never produced. The reader probes one byte past the cap so a stream that
/// ends exactly at it is not refused.
struct CappedReader<R> {
    inner: R,
    remaining: u64,
}

/// The marker a capped read fails with.
#[derive(Debug)]
struct ArchiveTooLarge;

impl std::fmt::Display for ArchiveTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the package archive expands past its limit")
    }
}

impl std::error::Error for ArchiveTooLarge {}

impl<R> CappedReader<R> {
    /// Caps how many bytes `inner` may yield.
    fn new(inner: R, cap: u64) -> Self {
        Self {
            inner,
            remaining: cap,
        }
    }
}

impl<R: std::io::Read> std::io::Read for CappedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut probe = [0_u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => Err(archive_limit_error()),
            };
        }
        let wanted = usize::try_from(self.remaining)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        let read = self.inner.read(&mut buffer[..wanted])?;
        self.remaining = self.remaining.saturating_sub(read as u64);

        Ok(read)
    }
}

/// Returns the error a capped read fails with.
fn archive_limit_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, ArchiveTooLarge)
}

/// Maps one archive read error, naming a cap overflow as too large.
fn archive_error(error: std::io::Error) -> PluginError {
    if error
        .get_ref()
        .is_some_and(|cause| cause.is::<ArchiveTooLarge>())
    {
        return PluginError::TooLarge(
            "the package archive expands to more bytes than a package may hold".to_owned(),
        );
    }

    PluginError::Archive(error.to_string())
}

/// Returns the digest of a package.
///
/// The digest is the SHA-256, in hex, of every entry in sorted order: the path
/// bytes, a NUL, the length in decimal, a NUL, then the bytes. A `BTreeMap`
/// already iterates in sorted order, so two maps with the same entries answer
/// the same digest however they were built. One pass over one buffer: the
/// digest is never hashed twice.
#[must_use]
pub fn digest(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in files {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(bytes.len().to_string().as_bytes());
        hasher.update([0]);
        hasher.update(bytes);
    }

    hex(&hasher.finalize())
}

/// Returns bytes as lowercase hexadecimal text.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        // Writing to a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
    }

    text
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
        // `name` rules bind the frontmatter to the directory that holds it.
        if !valid_skill_name(&document.name) {
            skipped.push(format!(
                "{key}: a skill name is 1 to 64 lowercase letters, digits, or hyphens, with no \
                 leading, trailing, or doubled hyphen"
            ));
            continue;
        }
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

/// Whether the name is one the Agent Skills specification allows.
///
/// The name is a skill's directory name: 1 to 64 lowercase letters, digits, or
/// hyphens, not beginning or ending with one and with no doubled hyphen.
fn valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
        && !name.contains("--")
}

/// Whether the URL is one a server may be reached at: §7.2.1.
///
/// The package schema validation uses the same rule as the archive fetch: a URL
/// that carries a query string is refused, because a query may carry a
/// credential into the record (an endpoint configured as
/// `?access_token=…`), and a report must never preserve it.
fn valid_server_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|address| addressable(&address))
}

/// Whether one address is one the Space may call or fetch from: HTTPS anywhere,
/// or HTTP on a loopback address, with no user information, query string, or
/// fragment.
///
/// This is §7.2.1's transport rule for MCP endpoints, and the same rule admits
/// a package archive address: a bearer token never comes from a URL, and a
/// fragment names nothing a server answers at. A query string is refused too: a
/// URL a package or an Admin wrote may carry a credential in it, and neither a
/// skipped entry nor an error may echo one.
fn addressable(address: &reqwest::Url) -> bool {
    let transport = match address.scheme() {
        "https" => address.has_host(),
        "http" => is_loopback(address),
        _ => false,
    };

    transport
        && address.username().is_empty()
        && address.password().is_none()
        && address.query().is_none()
        && address.fragment().is_none()
}

/// Whether the address is on this machine, so HTTP needs no certificate.
fn is_loopback(address: &reqwest::Url) -> bool {
    match address.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback()),
        None => false,
    }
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

/// Refuses an address the Space does not fetch a package from: HTTPS anywhere,
/// or HTTP on a loopback address, with no user information, query string, or
/// fragment.
fn require_addressable(address: &reqwest::Url) -> Result<(), PluginError> {
    if addressable(address) {
        return Ok(());
    }

    Err(PluginError::Fetch(
        "a package archive address is https, or http on a loopback address, and carries no user \
         information, query string, or fragment"
            .to_owned(),
    ))
}

/// Returns why one request failed, without repeating the URL it named.
fn fetch_error(error: reqwest::Error) -> PluginError {
    let reason = if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "the connection failed"
    } else if error.is_body() || error.is_decode() {
        "the response body could not be read"
    } else if error.is_redirect() {
        "a redirect could not be followed"
    } else if error.is_builder() || error.is_request() {
        "the request could not be sent"
    } else {
        "the request failed"
    };

    PluginError::Fetch(reason.to_owned())
}

/// Returns where a redirect answer points, or `None` when it is not one.
fn redirect(response: &reqwest::Response) -> Option<&str> {
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }

    response
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()
}

/// Reads a body as it arrives, refusing one past [`MAX_PACKAGE_BYTES`].
async fn read_body(response: reqwest::Response) -> Result<Vec<u8>, PluginError> {
    let mut bytes = Vec::new();
    let mut total = 0_u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(fetch_error)?;
        // The limit is applied to what has arrived, so a body larger than a
        // package may be is refused without ever being held whole.
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_PACKAGE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "a package is more than {MAX_PACKAGE_BYTES} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }

    Ok(bytes)
}

/// Adds one read file to a package map, applying the byte limits.
///
/// What a package may hold is counted by its reader: a directory tree, a
/// tarball, and a fetched body are bounded by different walks.
fn insert(
    files: &mut BTreeMap<String, Vec<u8>>,
    total: &mut u64,
    path: String,
    bytes: Vec<u8>,
) -> Result<(), PluginError> {
    if bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "one package file is more than {MAX_PACKAGE_FILE_BYTES} bytes"
        )));
    }
    *total = total.saturating_add(bytes.len() as u64);
    if *total > MAX_PACKAGE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "a package is more than {MAX_PACKAGE_BYTES} bytes"
        )));
    }
    files.insert(path, bytes);

    Ok(())
}

/// Returns one package-relative path, or refuses a path that leaves the root.
///
/// A package path is relative to the plugin root: no component may be `..`,
/// and no component may hold a separator that another platform's filesystem
/// would read as one.
fn normalize(raw: &str) -> Result<String, PluginError> {
    let escape = |cause: &str| PluginError::Escape(format!("{raw} {cause}"));
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(escape("is not a relative path"));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(escape("leaves the plugin root")),
            part if part.contains('\\') || part.contains('\0') => {
                return Err(escape("holds a separator inside a component"));
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(escape("names no file"));
    }

    Ok(parts.join("/"))
}

/// Strips the one leading directory component every entry shares, which is how
/// a repository archive wraps its package.
fn strip_root(files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    let Some(first) = files.keys().next() else {
        return files;
    };
    let Some((root, _)) = first.split_once('/') else {
        return files;
    };
    let shared = files
        .keys()
        .all(|key| key.split_once('/').is_some_and(|(head, _)| head == root));
    if !shared {
        return files;
    }

    files
        .into_iter()
        .map(|(key, bytes)| {
            (
                key.split_once('/')
                    .map_or(key.as_str(), |(_, rest)| rest)
                    .to_owned(),
                bytes,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    use super::open_child_file;
    use super::{
        ArchiveTooLarge, AssetMediaType, CappedReader, MAX_PACKAGE_ASSET_BYTES, MAX_PACKAGE_BYTES,
        MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES, MCP_SCHEMA, PLUGIN_SCHEMA,
        PackageScript, PackageServer, PackageTransport, PluginError, Source, authorize_source,
        digest, extract_archive, fetch_archive, fetch_archive_within, parse_source,
        read_authorized_directory, read_directory, read_installed_package, repository_archive_url,
        reserved_stdio_env_name, validate,
    };

    /// One commit object id: a git SHA-1 in lowercase hexadecimal.
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    /// Builds a package file map from `(path, text)` pairs.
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

    /// Builds a `.tar.gz` whose entry names are written straight into the
    /// header, so a test can name a path the builder itself refuses.
    fn raw_tarball(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, bytes) in entries {
            assert!(name.len() <= 100, "a header holds 100 name bytes");
            let mut header = tar::Header::new_gnu();
            header.as_old_mut().name[..name.len()].copy_from_slice(name);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, *bytes).unwrap();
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
    fn reads_a_repository_pinned_to_a_commit() {
        let source = parse_source(&format!("https://github.com/acme/weekly-tools@{COMMIT}"))
            .expect("a pinned repository is a source");
        assert_eq!(
            source,
            Source::Repository {
                url: "https://github.com/acme/weekly-tools".to_owned(),
                commit: COMMIT.to_owned(),
            }
        );
        // A trailing slash names the same repository.
        assert_eq!(
            parse_source(&format!("https://github.com/acme/weekly-tools/@{COMMIT}")).unwrap(),
            source
        );
        // A SHA-256 object id is a commit too.
        let sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_source(&format!("https://github.com/acme/weekly-tools@{sha256}")).unwrap(),
            Source::Repository {
                url: "https://github.com/acme/weekly-tools".to_owned(),
                commit: sha256.to_owned(),
            }
        );
    }

    #[test]
    fn reads_a_directory_path() {
        assert_eq!(
            parse_source("./plugins/weekly").unwrap(),
            Source::Directory {
                path: std::path::PathBuf::from("./plugins/weekly")
            }
        );
        assert_eq!(
            parse_source("/srv/plugins/weekly").unwrap(),
            Source::Directory {
                path: std::path::PathBuf::from("/srv/plugins/weekly")
            }
        );
        // A path with no scheme is a directory however it is spelled.
        assert_eq!(
            parse_source("plugins/weekly").unwrap(),
            Source::Directory {
                path: std::path::PathBuf::from("plugins/weekly")
            }
        );
    }

    #[test]
    fn refuses_a_source_that_names_no_commit() {
        for raw in [
            "",
            "   ",
            "https://github.com/acme/weekly-tools",
            "https://github.com/acme/weekly-tools@",
            "https://github.com/acme/weekly-tools @0123456789abcdef",
            "https://github.com/acme/weekly-tools@0123456 789",
        ] {
            let error = parse_source(raw).unwrap_err();
            assert!(
                matches!(error, PluginError::InvalidSource(_)),
                "{raw:?} must be refused, answered {error}"
            );
        }
    }

    #[test]
    fn refuses_a_branch_or_tag_in_place_of_a_commit() {
        // A repository source names one immutable object id. A branch or tag
        // may name different bytes tomorrow, so it is not a commit source.
        for name in [
            "main",
            "master",
            "v1.2.3",
            "release/1.0",
            "feature/weekly",
            "HEAD",
            "0123456",
        ] {
            let error =
                parse_source(&format!("https://github.com/acme/weekly@{name}")).unwrap_err();
            assert!(
                matches!(error, PluginError::InvalidSource(_)),
                "{name:?} must be refused, answered {error}"
            );
            assert!(
                error.to_string().contains("commit object id"),
                "the refusal names the commit rule, answered {error}"
            );
        }
    }

    #[test]
    fn refuses_a_commit_outside_its_shape() {
        for commit in [
            "0".repeat(39),
            "0".repeat(41),
            "0".repeat(63),
            "0".repeat(65),
            format!("{}g", "0".repeat(39)),
            "A".repeat(40),
            format!("{};rm", "0".repeat(37)),
            "0123456789abcdef\n0123456789abcdef\n0123456789".to_owned(),
        ] {
            let error =
                parse_source(&format!("https://github.com/acme/weekly@{commit}")).unwrap_err();
            assert!(
                matches!(error, PluginError::InvalidSource(_)),
                "{commit:?} must be refused, answered {error}"
            );
        }
    }

    #[test]
    fn refuses_a_repository_url_that_is_not_an_address() {
        for raw in [
            format!("git://github.com/acme/weekly@{COMMIT}"),
            format!("https://@{COMMIT}"),
            format!("https://someone:secret@github.com/acme/weekly@{COMMIT}"),
            format!("file:///srv/weekly@{COMMIT}"),
            format!("https://github.com/acme/weekly#fragment@{COMMIT}"),
        ] {
            let error = parse_source(&raw).unwrap_err();
            assert!(
                matches!(error, PluginError::InvalidSource(_)),
                "{raw:?} must be refused, answered {error}"
            );
            assert!(
                !error.to_string().contains("secret"),
                "a URL's user information is not repeated, answered {error}"
            );
        }
    }

    #[test]
    fn refuses_a_repository_url_that_carries_a_query() {
        // A query names something other than the repository the commit pins:
        // what the archive URL would drop, the source must not keep.
        let raw = format!("https://github.com/acme/weekly?token=supersecret@{COMMIT}");
        let error = parse_source(&raw).unwrap_err();

        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "a URL with a query is refused, answered {error}"
        );
        assert!(
            !error.to_string().contains("supersecret"),
            "a URL's query is not repeated, answered {error}"
        );
    }

    #[test]
    fn a_package_digest_is_stable_and_names_its_content() {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("LICENSE", "MIT"),
        ]);
        let same = package(&[
            ("LICENSE", "MIT"),
            ("plugin.json", &plugin_json("weekly.tools")),
        ]);
        let other = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("LICENSE", "APACHE"),
        ]);
        let more = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("LICENSE", "MIT"),
            ("CHANGELOG.md", "1.0.0"),
        ]);

        assert_eq!(digest(&files), digest(&files));
        assert_eq!(
            digest(&files),
            digest(&same),
            "a map is read in sorted order"
        );
        assert_ne!(digest(&files), digest(&other));
        assert_ne!(digest(&files), digest(&more));
        // An empty package is a digest of nothing, not a panic.
        assert_eq!(digest(&BTreeMap::new()), digest(&BTreeMap::new()));
    }

    #[test]
    fn a_package_digest_is_one_sha256_over_the_canonical_buffer() {
        // The canonical buffer is, per entry in sorted order: the path bytes, a
        // NUL, the length in decimal, a NUL, and the bytes. This SHA-256 was
        // computed over exactly that buffer for these two entries, so a double
        // hash or a different framing would not answer it.
        let files = package(&[("b", "two"), ("a", "one")]);

        assert_eq!(
            digest(&files),
            "d4fcad726c5fe31fb48171feca00869c5522b7f88db0b0fe379309ca927fab7f"
        );
        // The digest of no entries is the SHA-256 of the empty buffer.
        assert_eq!(
            digest(&BTreeMap::new()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn unpacks_a_gzipped_tarball_and_strips_the_shared_root() {
        let bytes = tarball(&[
            (
                "repo-0123456/plugin.json",
                plugin_json("weekly.tools").as_bytes(),
            ),
            (
                "repo-0123456/skills/summarize/SKILL.md",
                skill_md("summarize", "Report.").as_bytes(),
            ),
        ]);
        let mut skipped = Vec::new();

        let files = extract_archive(&bytes, &mut skipped).expect("a package archive unpacks");

        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json", "skills/summarize/SKILL.md"]
        );
    }

    #[test]
    fn a_tarball_of_one_package_root_keeps_every_path() {
        // A package tarball has no wrapping directory, so nothing is stripped.
        let bytes = tarball(&[
            ("plugin.json", plugin_json("weekly.tools").as_bytes()),
            (
                "skills/summarize/SKILL.md",
                skill_md("summarize", "Report.").as_bytes(),
            ),
        ]);
        let mut skipped = Vec::new();

        let files = extract_archive(&bytes, &mut skipped).unwrap();

        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json", "skills/summarize/SKILL.md"]
        );
    }

    #[test]
    fn refuses_a_path_that_leaves_the_plugin_root() {
        for name in [
            &b"../plugin.json"[..],
            &b"/etc/plugin.json"[..],
            &b"a/../../b"[..],
        ] {
            let bytes = raw_tarball(&[(name, b"{}")]);
            let mut skipped = Vec::new();

            let error = extract_archive(&bytes, &mut skipped).unwrap_err();

            assert!(
                matches!(error, PluginError::Escape(_)),
                "{} must be refused, answered {error}",
                String::from_utf8_lossy(name)
            );
            assert!(
                !error.to_string().contains("{}"),
                "no file contents in a report"
            );
        }
    }

    #[test]
    fn skips_a_link_and_reports_it() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut regular = tar::Header::new_gnu();
        regular.set_entry_type(tar::EntryType::Regular);
        regular.set_size(2);
        regular.set_mode(0o644);
        builder
            .append_data(&mut regular, "plugin.json", &b"{}"[..])
            .unwrap();
        for (kind, target) in [
            (tar::EntryType::Symlink, "../outside.md"),
            (tar::EntryType::Link, "plugin.json"),
        ] {
            let mut link = tar::Header::new_gnu();
            link.set_entry_type(kind);
            link.set_size(0);
            link.set_mode(0o777);
            builder.append_link(&mut link, "linked.md", target).unwrap();
        }
        builder.finish().unwrap();
        let bytes = gzip(builder.into_inner().unwrap());
        let mut skipped = Vec::new();

        let files = extract_archive(&bytes, &mut skipped).expect("a link is skipped, not fatal");

        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json"]
        );
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert!(skipped.iter().all(|report| report.contains("linked.md")));
    }

    #[test]
    fn refuses_a_package_of_too_many_files() {
        // One file past the limit is under the entry limit: it is the file
        // count, not the entry count, that must refuse this package.
        let entries: Vec<(String, &[u8])> = (0..MAX_PACKAGE_FILES + 1)
            .map(|index| (format!("file-{index}.md"), &b"x"[..]))
            .collect();
        let bytes = tarball(
            &entries
                .iter()
                .map(|(path, bytes)| (path.as_str(), *bytes))
                .collect::<Vec<_>>(),
        );
        let mut skipped = Vec::new();

        let error = extract_archive(&bytes, &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("files"),
            "answered {error}"
        );
    }

    #[test]
    fn refuses_a_file_larger_than_the_limit() {
        let big = vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize + 1];
        let bytes = tarball(&[("plugin.json", &big)]);
        let mut skipped = Vec::new();

        let error = extract_archive(&bytes, &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::TooLarge(_)),
            "answered {error}"
        );
    }

    #[test]
    fn refuses_a_tarball_that_would_expand_past_the_package_limit() {
        // Five mebibytes of one byte compresses to a few kilobytes, so the
        // uncompressed size is what refuses it, before it is read.
        let big = vec![0_u8; 5 * 1024 * 1024];
        let bytes = tarball(&[("bomb.bin", &big)]);

        assert!(
            bytes.len() < big.len() / 10,
            "the test archive is a compression bomb"
        );
        let mut skipped = Vec::new();
        let error = extract_archive(&bytes, &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::TooLarge(_)),
            "answered {error}"
        );
    }

    #[test]
    fn refuses_a_package_of_too_many_entries() {
        // Empty directories are entries too, so a tarball of them is bounded.
        let mut builder = tar::Builder::new(Vec::new());
        for index in 0..MAX_PACKAGE_ENTRIES + 1 {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            builder
                .append_data(&mut header, format!("dir-{index}/"), std::io::empty())
                .unwrap();
        }
        builder.finish().unwrap();
        let bytes = gzip(builder.into_inner().unwrap());
        let mut skipped = Vec::new();

        let error = extract_archive(&bytes, &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("entries"),
            "answered {error}"
        );
    }

    #[test]
    fn a_capped_reader_refuses_to_expand_past_its_cap() {
        use std::io::Read as _;

        let mut reader = CappedReader::new(std::io::repeat(b'x'), 16);
        let mut bytes = Vec::new();

        let error = reader.read_to_end(&mut bytes).unwrap_err();

        assert!(
            error
                .get_ref()
                .is_some_and(|cause| cause.is::<ArchiveTooLarge>()),
            "a read past the cap fails with the marker, answered {error}"
        );
        assert!(bytes.len() <= 16, "at most the cap is read");
    }

    #[test]
    fn refuses_a_package_of_too_many_bytes() {
        // Forty-two files of the most one file may carry.
        let file = vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize];
        let entries: Vec<(String, &[u8])> = (0..42)
            .map(|index| (format!("file-{index}.md"), file.as_slice()))
            .collect();
        let bytes = tarball(
            &entries
                .iter()
                .map(|(path, bytes)| (path.as_str(), *bytes))
                .collect::<Vec<_>>(),
        );
        let mut skipped = Vec::new();

        let error = extract_archive(&bytes, &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("package"),
            "answered {error}"
        );
    }

    #[test]
    fn refuses_bytes_that_are_not_a_gzipped_tarball() {
        let mut skipped = Vec::new();

        assert!(matches!(
            extract_archive(b"not an archive", &mut skipped),
            Err(PluginError::Archive(_))
        ));
        // A gzipped block that is no tar header fails the header checksum.
        assert!(matches!(
            extract_archive(&gzip(vec![b'a'; 1024]), &mut skipped),
            Err(PluginError::Archive(_))
        ));
    }

    #[test]
    fn reads_a_directory_into_a_package() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("weekly");
        std::fs::create_dir_all(root.join("skills/summarize")).unwrap();
        std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        std::fs::write(
            root.join("skills/summarize/SKILL.md"),
            skill_md("summarize", "Report."),
        )
        .unwrap();
        let mut skipped = Vec::new();

        let files = read_directory(&root, &mut skipped).expect("a package directory reads");

        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json", "skills/summarize/SKILL.md"]
        );
    }

    /// One directory path as the only entry the Admin allows.
    fn allowed_entries(directory: &std::path::Path) -> Vec<String> {
        vec![
            directory
                .to_str()
                .expect("a tempdir path is text")
                .to_owned(),
        ]
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_directory_only_after_authorizing_its_root() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("packages");
        let root = allowed.join("weekly");
        std::fs::create_dir_all(root.join("skills/summarize")).unwrap();
        std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        std::fs::write(
            root.join("skills/summarize/SKILL.md"),
            skill_md("summarize", "Report."),
        )
        .unwrap();
        let mut skipped = Vec::new();

        let files = read_authorized_directory(&root, &allowed_entries(&allowed), &mut skipped)
            .expect("an allowed package directory reads");

        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json", "skills/summarize/SKILL.md"]
        );
    }

    #[test]
    fn refuses_a_directory_source_the_admin_does_not_allow() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("packages");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let entries = allowed_entries(&allowed);
        let mut skipped = Vec::new();

        // A directory outside the allowed root is refused.
        let error = read_authorized_directory(&outside, &entries, &mut skipped).unwrap_err();
        assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
        // A `..` traversal that resolves outside the allowed root is refused
        // after it is resolved, not by looking at the text.
        let escaped = allowed.join("..").join("outside");
        let error = read_authorized_directory(&escaped, &entries, &mut skipped).unwrap_err();
        assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
        // A directory that does not exist is a read error, not an allowed one.
        let error = read_authorized_directory(&dir.path().join("absent"), &entries, &mut skipped)
            .unwrap_err();
        assert!(matches!(error, PluginError::Read(_)), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlinked_root_that_leaves_the_allowed_directory() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("packages");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let link = dir.path().join("linked");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let mut skipped = Vec::new();

        let error =
            read_authorized_directory(&link, &allowed_entries(&allowed), &mut skipped).unwrap_err();

        assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_root_that_is_a_symlink_inside_the_allowed_directory() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("packages");
        let root = allowed.join("weekly");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        let link = allowed.join("linked-weekly");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let mut skipped = Vec::new();

        let files = read_authorized_directory(&link, &allowed_entries(&allowed), &mut skipped)
            .expect("a link inside the allowed directory is read as its target");

        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_a_package_directory_is_skipped_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("stolen.md")).unwrap();
        let mut skipped = Vec::new();

        let files =
            read_directory(dir.path(), &mut skipped).expect("a symlink is skipped, not fatal");

        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json"]
        );
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].contains("stolen.md"), "{skipped:?}");
        assert!(skipped[0].contains("symbolic link"), "{skipped:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_symlinked_component_is_skipped_and_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/notes.md"), "notes").unwrap();
        std::os::unix::fs::symlink("real", root.join("link")).unwrap();
        let mut skipped = Vec::new();

        let files = read_authorized_directory(root, &allowed_entries(root), &mut skipped)
            .expect("a symlink is skipped, not followed");

        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["real/notes.md"],
            "the link's target is read once, through its own name"
        );
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].contains("link"), "{skipped:?}");
        assert!(skipped[0].contains("symbolic link"), "{skipped:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_symlink_swapped_in_for_a_file_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let directory = std::fs::File::open(dir.path()).unwrap();
        std::fs::write(dir.path().join("report.md"), "report").unwrap();
        assert!(
            open_child_file(&directory, std::ffi::OsStr::new("report.md"), "report.md").is_ok(),
            "a regular file opens through its parent's descriptor"
        );
        // The metadata check saw a regular file; before it is opened the name
        // is replaced by a symlink. `O_NOFOLLOW` refuses that open instead of
        // reading the link's target.
        std::fs::remove_file(dir.path().join("report.md")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("report.md")).unwrap();
        let error = open_child_file(&directory, std::ffi::OsStr::new("report.md"), "report.md")
            .unwrap_err();
        assert!(matches!(error, PluginError::Read(_)), "answered {error}");
        assert!(
            error.to_string().contains("symbolic link"),
            "the refusal names the symlink, answered {error}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_fifo_in_a_package_directory_is_skipped_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(root.join("pipe"))
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo creates a FIFO");
        let mut skipped = Vec::new();

        let files = read_authorized_directory(root, &allowed_entries(root), &mut skipped)
            .expect("a FIFO is skipped, not fatal");

        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json"]
        );
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].contains("pipe"), "{skipped:?}");
        assert!(skipped[0].contains("not a regular file"), "{skipped:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refuses_a_fifo_supplied_as_the_source_root() {
        // The root is opened as a directory before anything is read from it, so
        // a FIFO names a refusal rather than blocking for a writer forever.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("pipe");
        let status = std::process::Command::new("mkfifo")
            .arg(&root)
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo creates a FIFO");
        let mut skipped = Vec::new();

        let error = read_authorized_directory(&root, &allowed_entries(dir.path()), &mut skipped)
            .unwrap_err();

        assert!(matches!(error, PluginError::Read(_)), "answered {error}");
        assert!(
            error.to_string().contains("pipe"),
            "the refusal names the source, answered {error}"
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn refuses_a_directory_source_on_a_platform_that_is_not_linux() {
        // Every platform other than Linux, macOS among them: the install path
        // refuses a directory before it opens anything, and points at the
        // repository source that installs the same package.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        let mut skipped = Vec::new();

        let error =
            read_authorized_directory(dir.path(), &allowed_entries(dir.path()), &mut skipped)
                .unwrap_err();

        assert!(matches!(error, PluginError::Read(_)), "answered {error}");
        let report = error.to_string();
        assert!(
            report.contains("supported only on Linux"),
            "the refusal names the platform limit, answered {report}"
        );
        assert!(
            report.contains("repository source"),
            "the refusal names the source that works, answered {report}"
        );
    }

    #[test]
    fn refuses_a_directory_past_a_limit() {
        let files = tempfile::tempdir().unwrap();
        for index in 0..MAX_PACKAGE_FILES + 1 {
            std::fs::write(files.path().join(format!("file-{index}.md")), "x").unwrap();
        }
        let mut skipped = Vec::new();

        // A directory of one file past the file limit is refused for its
        // files, even though its entries are below the entry limit.
        let error = read_directory(files.path(), &mut skipped).unwrap_err();
        assert!(
            matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("files"),
            "answered {error}"
        );

        // Empty directories are entries too, so a tree of them is refused for
        // its entries, even though it holds no file.
        let directories = tempfile::tempdir().unwrap();
        for index in 0..MAX_PACKAGE_ENTRIES + 1 {
            std::fs::create_dir(directories.path().join(format!("dir-{index}"))).unwrap();
        }
        let error = read_directory(directories.path(), &mut skipped).unwrap_err();
        assert!(
            matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("entries"),
            "answered {error}"
        );

        let big = tempfile::tempdir().unwrap();
        for index in 0..42 {
            std::fs::write(
                big.path().join(format!("file-{index}.md")),
                vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize],
            )
            .unwrap();
        }

        assert!(matches!(
            read_directory(big.path(), &mut skipped),
            Err(PluginError::TooLarge(_))
        ));
    }

    #[test]
    fn refuses_a_huge_local_file_without_reading_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.json"), plugin_json("weekly.tools")).unwrap();
        std::fs::write(
            dir.path().join("huge.md"),
            vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize + 1],
        )
        .unwrap();
        let mut skipped = Vec::new();

        let error = read_directory(dir.path(), &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::TooLarge(_)),
            "answered {error}"
        );
    }

    #[test]
    fn refuses_a_path_that_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plugin.json");
        std::fs::write(&file, plugin_json("weekly.tools")).unwrap();
        let mut skipped = Vec::new();

        assert!(matches!(
            read_directory(&file, &mut skipped),
            Err(PluginError::Read(_))
        ));
        assert!(matches!(
            read_directory(&dir.path().join("absent"), &mut skipped),
            Err(PluginError::Read(_))
        ));
    }

    /// One repository source at the test commit.
    fn repository(url: &str) -> Source {
        Source::Repository {
            url: url.to_owned(),
            commit: COMMIT.to_owned(),
        }
    }

    #[test]
    fn authorizes_a_directory_source_at_or_below_an_allowed_directory() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("packages");
        let package = allowed.join("weekly");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir(dir.path().join("packages-other")).unwrap();
        std::fs::create_dir(dir.path().join("outside")).unwrap();
        let allowed_entry = allowed.to_str().unwrap().to_owned();

        // The allowed directory itself and a package below it are allowed.
        assert!(
            authorize_source(
                &Source::Directory {
                    path: allowed.clone()
                },
                std::slice::from_ref(&allowed_entry)
            )
            .is_ok()
        );
        assert!(
            authorize_source(
                &Source::Directory {
                    path: package.clone()
                },
                std::slice::from_ref(&allowed_entry)
            )
            .is_ok()
        );
        // A sibling whose name only starts with the allowed path is not below
        // it: the comparison is on a path-component boundary.
        assert!(matches!(
            authorize_source(
                &Source::Directory {
                    path: dir.path().join("packages-other")
                },
                std::slice::from_ref(&allowed_entry)
            ),
            Err(PluginError::NotAllowed(_))
        ));
        // A `..` traversal that resolves outside the allowed directory is
        // refused after it is resolved, not by looking at the text.
        let escaped = Source::Directory {
            path: package.join("..").join("..").join("outside"),
        };
        assert!(matches!(
            authorize_source(&escaped, std::slice::from_ref(&allowed_entry)),
            Err(PluginError::NotAllowed(_))
        ));
        // A missing allowed entry is an error for that entry only; another
        // entry may still match.
        let missing = dir.path().join("absent").to_str().unwrap().to_owned();
        assert!(
            authorize_source(
                &Source::Directory {
                    path: package.clone()
                },
                &[missing.clone(), allowed_entry.clone()]
            )
            .is_ok()
        );
        assert!(matches!(
            authorize_source(
                &Source::Directory {
                    path: package.clone()
                },
                &[missing]
            ),
            Err(PluginError::NotAllowed(_))
        ));
        // A URL entry is a repository entry, never a directory entry.
        assert!(matches!(
            authorize_source(
                &Source::Directory {
                    path: package.clone()
                },
                &["https://github.com/acme/".to_owned()]
            ),
            Err(PluginError::NotAllowed(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_source_root_is_resolved_before_it_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("packages");
        let package = allowed.join("weekly");
        std::fs::create_dir_all(&package).unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let allowed_entry = allowed.to_str().unwrap().to_owned();

        // A root that is a symlink inside the allowed directory is read as its
        // target, which is below the allowed directory.
        let inside_link = dir.path().join("inside-link");
        std::os::unix::fs::symlink(&package, &inside_link).unwrap();
        assert!(
            authorize_source(
                &Source::Directory { path: inside_link },
                std::slice::from_ref(&allowed_entry)
            )
            .is_ok()
        );

        // A root that resolves outside the allowed directory is refused.
        let outside_link = dir.path().join("outside-link");
        std::os::unix::fs::symlink(&outside, &outside_link).unwrap();
        assert!(matches!(
            authorize_source(&Source::Directory { path: outside_link }, &[allowed_entry]),
            Err(PluginError::NotAllowed(_))
        ));
    }

    #[test]
    fn authorizes_a_repository_source_at_or_below_an_allowed_url() {
        let source = repository("https://github.com/acme/reports");
        for allowed in [
            "https://github.com/",
            "https://github.com/acme",
            "https://github.com/acme/",
            "https://github.com/acme/reports",
        ] {
            assert!(
                authorize_source(&source, &[allowed.to_owned()]).is_ok(),
                "{allowed} allows the source"
            );
        }
        for allowed in [
            // A path-component boundary, not a raw prefix.
            "https://github.com/acmex/",
            // A different scheme, host, or port is a different origin.
            "http://github.com/acme/",
            "https://gitlab.com/acme/",
            "https://github.com:8443/acme/",
            // User information, a query string, and a fragment never name an
            // allowed prefix.
            "https://someone:secret@github.com/acme/",
            "https://github.com/acme/?access_token=supersecret",
            "https://github.com/acme/#fragment",
            // A path entry is not a URL entry.
            "/srv/neha-packages",
        ] {
            assert!(
                authorize_source(&source, &[allowed.to_owned()]).is_err(),
                "{allowed} must not allow the source"
            );
        }

        // A source URL that carries user information is refused, and the
        // refusal does not repeat the secret.
        let secret = repository("https://someone:secret@github.com/acme/reports");
        let error =
            authorize_source(&secret, &["https://github.com/acme/".to_owned()]).unwrap_err();
        assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
        assert!(!error.to_string().contains("secret"), "{error}");
        // A non-loopback HTTP source is not one this Space fetches.
        assert!(
            authorize_source(
                &repository("http://example.com/acme/reports"),
                &["http://example.com/acme/".to_owned()]
            )
            .is_err()
        );
    }

    #[test]
    fn names_the_archive_of_a_repository_source() {
        let source = repository("https://github.com/acme/reports/");
        let address = repository_archive_url(&source).unwrap();

        assert_eq!(
            address.as_str(),
            format!("https://github.com/acme/reports/archive/{COMMIT}.tar.gz")
        );
        // The commit is the archive path's last segment, not text appended to
        // a serialized URL.
        let expected = format!("{COMMIT}.tar.gz");
        assert_eq!(
            address.path_segments().unwrap().next_back(),
            Some(expected.as_str())
        );
        assert!(address.query().is_none());
        assert!(address.fragment().is_none());
        assert!(matches!(
            repository_archive_url(&Source::Directory {
                path: std::path::PathBuf::from("/srv/weekly")
            }),
            Err(PluginError::NotFetched)
        ));
    }

    #[test]
    fn builds_the_archive_path_from_the_urls_segments() {
        // A source built by hand may carry a query; the archive address is
        // built from the URL's parsed path, so the commit stays the last
        // segment and no query survives.
        let source = repository("https://github.com/acme/reports?ref=main");
        let address = repository_archive_url(&source).unwrap();

        assert_eq!(
            address.as_str(),
            format!("https://github.com/acme/reports/archive/{COMMIT}.tar.gz")
        );
        let expected = format!("{COMMIT}.tar.gz");
        assert_eq!(
            address.path_segments().unwrap().next_back(),
            Some(expected.as_str())
        );
        assert!(address.query().is_none());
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
    fn reads_an_installed_package_from_its_published_directory() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        std::fs::write(directory.path().join("plugin.json"), plugin_json("weekly"))
            .expect("the manifest is written");
        let mut skipped = Vec::new();

        let files = read_installed_package(directory.path(), &mut skipped)
            .expect("the published package reads");

        assert_eq!(
            files.get("plugin.json"),
            Some(&plugin_json("weekly").into_bytes())
        );
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(validate(&files).unwrap().manifest.name, "weekly");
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

    /// Serves one scripted archive fetch.
    async fn archive_server() -> String {
        use axum::extract::Path;
        use axum::http::header::LOCATION;
        use axum::http::{HeaderValue, StatusCode};
        use axum::response::Response;
        use axum::routing::get;
        use axum::{Router, body::Body};

        let app = Router::new().route(
            "/{*name}",
            get(|Path(name): Path<String>| async move {
                let route = name.split('/').next().unwrap_or_default();
                // One route answers late, so a fetch's total timeout can be
                // observed without a long test.
                if route == "slow" {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                let (status, headers) = match route {
                    "ok" | "slow" => (StatusCode::OK, Vec::new()),
                    "one" => (StatusCode::FOUND, vec![(LOCATION, "/two")]),
                    "two" => (StatusCode::SEE_OTHER, vec![(LOCATION, "/three")]),
                    "three" => (StatusCode::TEMPORARY_REDIRECT, vec![(LOCATION, "/ok")]),
                    "loop" => (StatusCode::FOUND, vec![(LOCATION, "/loop")]),
                    "away" => (
                        StatusCode::FOUND,
                        vec![(LOCATION, "http://deploy.example.com/archive/abc.tar.gz")],
                    ),
                    "nowhere" => (StatusCode::FOUND, Vec::new()),
                    "big" => (StatusCode::OK, Vec::new()),
                    _ => (StatusCode::NOT_FOUND, Vec::new()),
                };
                let body = if route == "big" {
                    Body::from(vec![0u8; MAX_PACKAGE_BYTES as usize + 1])
                } else if route == "ok" || route == "slow" {
                    Body::from(tarball(&[(
                        "plugin.json",
                        plugin_json("weekly.tools").as_bytes(),
                    )]))
                } else {
                    Body::empty()
                };
                let mut response = Response::builder().status(status);
                for (name, value) in headers {
                    response = response.header(name, HeaderValue::from_static(value));
                }

                response.body(body).unwrap()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        format!("http://{address}")
    }

    #[tokio::test]
    async fn fetches_the_archive_of_a_repository_source() {
        let server = archive_server().await;
        let source = parse_source(&format!("{server}/ok@{COMMIT}")).unwrap();
        let allowed = [server.clone()];

        let bytes = fetch_archive(&source, &allowed)
            .await
            .expect("an archive fetches");

        let mut skipped = Vec::new();
        let files = extract_archive(&bytes, &mut skipped).unwrap();
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["plugin.json"]
        );
    }

    #[tokio::test]
    async fn follows_three_redirects_and_no_more() {
        let server = archive_server().await;
        let allowed = [server.clone()];
        let source = parse_source(&format!("{server}/ok@{COMMIT}")).unwrap();
        let redirected = repository(&format!("{server}/one"));
        let looped = repository(&format!("{server}/loop"));

        assert_eq!(
            fetch_archive(&redirected, &allowed).await.unwrap(),
            fetch_archive(&source, &allowed).await.unwrap(),
            "three redirects are followed"
        );
        assert!(matches!(
            fetch_archive(&looped, &allowed).await,
            Err(PluginError::Fetch(_))
        ));
    }

    #[tokio::test]
    async fn fetches_a_redirect_only_within_the_allowed_urls() {
        let server = archive_server().await;
        // The source and every redirect answer an allowed prefix, so the chain
        // to `/ok` is followed.
        let allowed = [
            format!("{server}/one"),
            format!("{server}/two"),
            format!("{server}/three"),
            format!("{server}/ok"),
        ];
        let bytes = fetch_archive(&repository(&format!("{server}/one")), &allowed)
            .await
            .expect("every redirect is below an allowed URL");
        let mut skipped = Vec::new();
        extract_archive(&bytes, &mut skipped).expect("the fetched archive unpacks");

        // A redirect outside the allowed prefix is refused before it is
        // followed, even on the same origin.
        let error = fetch_archive(
            &repository(&format!("{server}/one")),
            &[format!("{server}/one")],
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, PluginError::NotAllowed(_)),
            "answered {error}"
        );

        // A redirect to a different origin is refused as well.
        let error = fetch_archive(&repository(&format!("{server}/away")), &[server])
            .await
            .unwrap_err();
        assert!(
            matches!(error, PluginError::NotAllowed(_) | PluginError::Fetch(_)),
            "answered {error}"
        );
    }

    #[tokio::test]
    async fn refuses_what_a_fetch_may_not_answer() {
        let server = archive_server().await;
        let allowed = [server.clone()];
        for url in [
            format!("{server}/nowhere"),
            format!("{server}/absent"),
            format!("{server}/away"),
            "http://deploy.example.com/weekly".to_owned(),
        ] {
            let error = fetch_archive(&repository(&url), &allowed)
                .await
                .unwrap_err();
            assert!(
                matches!(error, PluginError::Fetch(_) | PluginError::NotAllowed(_)),
                "answered {error}"
            );
        }

        // A source no allowed URL covers is refused before any request.
        let error = fetch_archive(
            &repository(&format!("{server}/ok")),
            &[format!("{server}/absent")],
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, PluginError::NotAllowed(_)),
            "answered {error}"
        );

        let big = repository(&format!("{server}/big"));
        assert!(matches!(
            fetch_archive(&big, &allowed).await,
            Err(PluginError::TooLarge(_))
        ));
    }

    #[tokio::test]
    async fn an_archive_fetch_times_out() {
        let server = archive_server().await;
        let allowed = [server.clone()];
        let source = repository(&format!("{server}/slow"));

        let error = fetch_archive_within(&source, &allowed, Duration::from_millis(50))
            .await
            .unwrap_err();

        assert!(matches!(error, PluginError::Fetch(_)), "answered {error}");
    }

    #[tokio::test]
    async fn a_directory_source_is_not_fetched() {
        let dir = tempfile::tempdir().unwrap();

        assert!(matches!(
            fetch_archive(
                &Source::Directory {
                    path: dir.path().to_owned()
                },
                &[]
            )
            .await,
            Err(PluginError::NotFetched)
        ));
    }
}
