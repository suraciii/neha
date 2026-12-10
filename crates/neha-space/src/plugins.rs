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
//! [`validate()`] reads that map against the Agent Plugins 1.0.0 specification at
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
mod validate;

pub(crate) use archive::{
    PackageExtraction, decode as decode_stored_archive, encode as encode_stored_archive,
    executable_paths as package_executable_paths, materialize as materialize_package,
    planned_root as planned_package_root,
};
#[cfg(test)]
pub use source::read_directory;
pub use source::{
    MAX_PACKAGE_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES, Source,
    authorize_source, digest, extract_archive, fetch_archive, parse_source,
    read_authorized_directory, read_installed_package, repository_archive_url,
};
pub use validate::{
    AssetMediaType, CLIENT_EXTENSION, MAX_HOMEPAGE_BYTES, MAX_PACKAGE_ASSET_BYTES, MCP_SCHEMA,
    Manifest, PLUGIN_SCHEMA, Package, PackageAsset, PackageScript, PackageServer, PackageSkill,
    PackageTransport, neha_version, validate,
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

/// Returns the typed identity of one package directory.
#[must_use]
pub fn directory_source_identity(path: &str) -> String {
    format!("directory:{path}")
}

use neha::id::Id;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

/// One MCP server a package brings, as a package view states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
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
