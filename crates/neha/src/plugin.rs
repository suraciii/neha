//! Wire shapes for Agent Plugin packages and package index browse results.

use crate::id::Id;
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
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

/// One configured package index, as a browse page states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageIndexView {
    /// The configured base URL, or the built-in official directory's URI.
    pub url: String,
    /// `"ready"` when the index was read, `"unavailable"` otherwise.
    pub state: String,
    /// Why the index is unavailable, when it is.
    pub error: Option<String>,
    /// When the index was fetched, when it was read.
    pub fetched_at: Option<Timestamp>,
}

/// One package an index offers, as a browse page states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct IndexEntryView {
    /// The position of the index in [`PackageBrowseView::indexes`].
    pub index: usize,
    /// The package's name in the index.
    pub name: String,
    /// The version the index declares.
    pub version: Option<String>,
    /// What the package is, clipped to what a page shows.
    pub description: Option<String>,
    /// The shelf the index files it under.
    pub category: Option<String>,
    /// The search words the index gives it.
    pub keywords: Vec<String>,
    /// Whether the Space holds a package under the same name.
    pub installed: bool,
    /// The icon as a data URL for a built-in package; remote entries have none.
    pub icon: Option<String>,
    /// The installed package's version under the same name, when it names one.
    pub installed_version: Option<String>,
    /// Whether the same source identity offers a parseable newer SemVer version.
    pub update_available: bool,
}

/// The built-in directory and configured indexes, with the packages they offer.
///
/// When enabled, the built-in directory comes first, followed by the configured
/// indexes in their configured order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageBrowseView {
    /// One entry per available directory or configured index, built-in first.
    pub indexes: Vec<PackageIndexView>,
    /// The packages of the directories that answered, in the same order.
    pub packages: Vec<IndexEntryView>,
    /// Whether some package the indexes offer is not in `packages`.
    pub truncated: bool,
}
