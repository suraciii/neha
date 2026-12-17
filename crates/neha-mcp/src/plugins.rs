//! Agent Plugins packages.
//!
//! A package is data: a `plugin.json` manifest, skills under `skills/`, and
//! MCP servers in `mcp.json`. This module reads a package without running
//! anything from it, validates it against the Agent Plugins 1.0.0 and 1.1.0
//! rules, and returns what the Space may register. A package with no root
//! `plugin.json` may name its manifest in `.claude-plugin/plugin.json` or
//! `.cursor-plugin/plugin.json`; those host manifests are read as data only,
//! and their host-only files are reported and ignored.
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
//! [`validate()`] reads that map against the Agent Plugins 1.0.0 and 1.1.0
//! specifications at <https://agent-plugins.org/>. A package with no root
//! `plugin.json` may name a `.claude-plugin/plugin.json` or
//! `.cursor-plugin/plugin.json` manifest instead; its conventional fields are
//! mapped into the same [`Manifest`], and its unsupported fields and host-only
//! files are reported in [`Package::skipped`] and never executed. The manifest
//! is fatal: a `plugin.json` that breaks the closed schema of §5 rejects the
//! whole package. Whatever the specification isolates to one component — a
//! `mcp.json` that breaks its top-level rules, an invalid skill, an invalid or
//! unsupported MCP server entry — is reported in [`Package::skipped`] and the
//! rest of the package still loads, as §7.2.2 and §11.3 require.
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
//!   the install expands the stored expression against the root shape a launch
//!   will use and skips a directory that leaves it, and the launch repeats that
//!   decision against its extraction. Any other `${...}` text is not a
//!   placeholder the client expands, so it names a directory with that literal
//!   name and is kept as written.
//!
//! The `ai.neha` client extension names a package's icon and preview image
//! under [`CLIENT_EXTENSION`], and the Neha versions it supports under
//! `engines`. Those fields are display data: one this module refuses is
//! reported in [`Package::skipped`] and the rest of the package still loads.

mod archive;
mod source;
mod svg;
mod synthesize;
mod validate;

pub use archive::{
    PackageExtraction, decode as decode_stored_archive, encode as encode_stored_archive,
    executable_paths as package_executable_paths, materialize as materialize_package,
    planned_root as planned_package_root,
};
#[cfg(any(test, feature = "test-support"))]
pub use source::read_directory;
pub use source::{
    MAX_PACKAGE_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES, Source,
    authorize_source, digest, extract_archive, extract_archive_subdir, fetch_archive, parse_source,
    read_authorized_directory, read_installed_package, repository_archive_url,
};
pub use synthesize::{
    DEFAULT_SYNTHESIZED_VERSION, InlineMcpPluginSpec, MAX_SYNTHESIZED_PLUGIN_NAME_BYTES,
    SYNTHESIZED_ENGINES, normalize_plugin_name, synthesize_mcp_plugin,
};
pub(crate) use validate::check_http_server;
pub use validate::{
    AssetMediaType, CLIENT_EXTENSION, MAX_HOMEPAGE_BYTES, MAX_PACKAGE_ASSET_BYTES, MCP_SCHEMA,
    MCP_SCHEMAS, Manifest, PLUGIN_SCHEMA, PLUGIN_SCHEMAS, Package, PackageAsset, PackageScript,
    PackageServer, PackageSkill, PackageTransport, asset_media_type_of, neha_version,
    safe_homepage, safe_icon, validate,
};

/// Returns the typed identity of one external package index.
#[must_use]
pub fn index_source_identity(base: &str) -> String {
    format!("index:{base}")
}

/// Returns the typed identity of one repository, independent of its commit.
#[must_use]
pub fn repository_source_identity(url: &str) -> String {
    format!("repository:{url}")
}

/// Returns the typed identity of one package directory in a repository.
///
/// A repository root package keeps the [`repository_source_identity`] the
/// record has always kept, and a `#<subdir>` package adds its subdirectory, so
/// a root package and a package in a subdirectory of the same repository are
/// separate installed packages and never update each other.
#[must_use]
pub fn repository_subdir_source_identity(url: &str, subdir: Option<&str>) -> String {
    match subdir {
        Some(subdir) => format!("repository:{url}#{subdir}"),
        None => repository_source_identity(url),
    }
}

/// Returns the typed identity of one package directory.
#[must_use]
pub fn directory_source_identity(path: &str) -> String {
    format!("directory:{path}")
}

/// Returns the typed identity of one inline MCP URL, independent of the
/// metadata its server publishes.
///
/// The URL is normalized the way an OAuth client URL is, so two spellings of
/// one endpoint name the same installed package for updates. `None` means the
/// text is not an address.
#[must_use]
pub fn url_source_identity(url: &str) -> Option<String> {
    neha::config::normalize_oauth_client_url(url).map(|normalized| format!("url:{normalized}"))
}

use thiserror::Error;

pub use crate::package_index::newer_version;
pub use neha::plugin::{PackageServerView, PackageSkillView, PackageView};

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
    /// The archive holds no package under the subdirectory the source names.
    #[error("the package archive holds no package under the subdirectory `{0}`")]
    Subdir(String),
    /// A package path leaves the plugin root.
    #[error("a package path leaves the plugin root: {0}")]
    Escape(String),
    /// The manifest breaks the closed `plugin.json` schema.
    #[error("the plugin manifest is invalid: {0}")]
    Manifest(String),
    /// An inline MCP server cannot be synthesized into a package.
    #[error("the inline MCP plugin cannot be synthesized: {0}")]
    Spec(String),
}
