//! Wire shapes for Agent Plugin packages and package index browse results.

use std::collections::BTreeMap;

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
    /// `streamable-http`, or `stdio` for a historical server row.
    pub transport: String,
    /// The address a `streamable-http` server is reached at.
    pub url: Option<String>,
    /// The executable a historical `stdio` server launched.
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

/// How a pure-Skill package asks the User's Bot to set up its credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageSetup {
    /// The Vault entry name the Bot creates or uses.
    pub credential: String,
    /// The sentence the Bot receives in its Chat to start the setup.
    pub prompt: String,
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
    /// How to set up the package's credential, when it declares it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub setup: Option<PackageSetup>,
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
    /// Whether the Operator marked this configured index as trusted.
    ///
    /// The built-in official directory is identified by its own URI and is
    /// always trusted; it reports `false` here. A configured index reports
    /// `true` when it is one of the Deployment's trusted indexes, whether or
    /// not the index answered.
    pub trusted: bool,
}

/// One package an index offers, as a browse page states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct IndexEntryView {
    /// The position of the index in [`PackageBrowseView::indexes`].
    pub index: usize,
    /// The package's name in the index.
    pub name: String,
    /// The version the index declares, or the current Neha release version for
    /// the built-in official directory.
    pub version: Option<String>,
    /// What the package is, clipped to what a page shows.
    pub description: Option<String>,
    /// The shelf the index files it under.
    pub category: Option<String>,
    /// The search words the index gives it.
    pub keywords: Vec<String>,
    /// Whether the Space holds a package under the same name.
    pub installed: bool,
    /// The icon as a data URL for a built-in or indexed package, when it has one.
    pub icon: Option<String>,
    /// The installed package's version under the same name, when it names one.
    pub installed_version: Option<String>,
    /// Whether the same source identity offers an update: an external index
    /// needs a parseable newer SemVer version, while the built-in official
    /// directory needs a changed content digest and an installed version no
    /// newer than this Neha release.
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
    /// The public MCP directory the Deployment lets its Spaces search, when one
    /// is enabled.
    ///
    /// `"integrations_sh"` or `"mcp_registry"`; absent means no public directory
    /// search is offered, so clients make no request to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_directory_kind: Option<String>,
    /// Whether this Deployment allows a Space Admin to add a custom MCP URL.
    ///
    /// Directory-sourced entries and configured indexes are unaffected. An
    /// older Space omits the field; it predates the policy gate and allows the
    /// custom URL path, so the client reads it as absent-or-true.
    #[serde(default = "allow_custom_mcp_urls_default")]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub allow_custom_mcp_urls: bool,
}

/// The default of [`PackageBrowseView::allow_custom_mcp_urls`] when a Space
/// written before the policy field answers.
const fn allow_custom_mcp_urls_default() -> bool {
    true
}

/// What an Admin asks a URL preview to read before installing it.
///
/// The MCP address is always the subject. The remaining fields are either a
/// public directory entry's published facts or an Admin's explicit override;
/// a field left out is filled from what the Space's probe finds. The preview
/// answers the resolved values it synthesized, and the install takes those
/// values back so the installed bytes are the previewed bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct UrlPreviewRequest {
    /// The Streamable HTTP MCP endpoint to read.
    pub url: String,
    /// The plugin name to use instead of the discovered one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The version to declare instead of the discovered one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The description to show instead of the discovered one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The homepage to show instead of the discovered one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Fixed visible headers the server configures; never credentials.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Whether the server needs a sign-in, when the caller knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_required: Option<bool>,
    /// Whether this address came from a public MCP directory search.
    ///
    /// When the Deployment disables custom URLs, the Space refuses a manual
    /// URL and accepts a directory-sourced one only after re-running the
    /// configured public directory's search and finding an entry with this
    /// exact address and fixed headers. The flag is a claim the Space checks,
    /// not a trust the client carries.
    #[serde(default)]
    pub from_public_directory: bool,
    /// The query a directory search used to find this entry, when it came from
    /// one.
    ///
    /// A hint the Space's provenance check searches first; it never changes the
    /// synthesized package or its digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_query: Option<String>,
}

/// The exact fields that determine one synthesized inline MCP Plugin's bytes.
///
/// `plugin_preview_url` answers this as `plugin`, and `plugin_install_url`
/// takes it back with the preview's digest. Every field here changes the
/// synthesized files, so the digest pins all of them: a changed URL, name,
/// version, description, homepage, header, sign-in flag, or icon changes the
/// digest and is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct UrlPluginInput {
    /// The Streamable HTTP MCP endpoint the package reaches.
    pub url: String,
    /// The plugin name, as the preview resolved it.
    pub name: String,
    /// The version the manifest declares, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What the package is, when it states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The package's homepage, when it states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// The visible headers the server configures, by name; never credentials.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Whether the server's tools need a sign-in before they are usable.
    #[serde(default)]
    pub auth_required: bool,
    /// The icon as a base64 `data:image/...` URL, when the preview found one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Whether this address came from a public MCP directory search.
    #[serde(default)]
    pub from_public_directory: bool,
    /// The query a directory search used to find this entry, when it came from
    /// one.
    ///
    /// A provenance hint only: it never changes the synthesized files, so it is
    /// excluded from the content digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_query: Option<String>,
}

/// One public tool summary a URL preview read, clipped by the probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct UrlToolView {
    /// The tool's name.
    pub name: String,
    /// What the tool does; empty when the server declares none.
    pub description: String,
}

/// What a URL preview read and what its package would install.
///
/// The package is the page the client shows: the same view an index preview
/// states, with the content digest the install pins. `plugin` is the exact
/// input the install needs for the same bytes. The remaining fields are what
/// the probe learned about the live server and do not change the digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct UrlPreviewView {
    /// The package the install would add, as a package page states one.
    pub package: PackageView,
    /// The exact inputs that reproduce the previewed bytes; send this back.
    pub plugin: UrlPluginInput,
    /// The public tool summaries the probe read, bounded.
    pub tools: Vec<UrlToolView>,
    /// How many public tool summaries the probe read in all.
    pub tool_count: usize,
    /// The RFC 9728 protected resource's name, when the server published one
    /// after refusing the anonymous handshake.
    pub resource_name: Option<String>,
    /// The RFC 9728 protected resource's documentation link, when valid.
    pub resource_documentation: Option<String>,
}

/// Inputs for probing a remote Streamable HTTP MCP server URL before adding a
/// personal server connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpUrlPreviewRequest {
    /// The Streamable HTTP MCP endpoint to probe.
    pub url: String,
    /// Optional server name override, validated against MCP server name rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional fixed non-secret headers declared by a public directory entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Whether this address came from a public MCP directory search.
    #[serde(default)]
    pub from_public_directory: bool,
    /// Optional search hint when the entry came from a public directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_query: Option<String>,
}

/// What a live probe read from one remote Streamable HTTP MCP server URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct McpUrlPreviewView {
    /// The trimmed Streamable HTTP MCP endpoint that was probed.
    pub url: String,
    /// Clean suggested MCP server name (1 to 32 ASCII letters, digits, or hyphens).
    pub name: String,
    /// Display title stated by the server, server card, or homepage, when valid.
    pub title: Option<String>,
    /// Description stated by the server, server card, or homepage, clipped.
    pub description: Option<String>,
    /// Server version stated by the handshake or server card, when valid.
    pub version: Option<String>,
    /// Validated homepage URL stated by the server or server card, when valid.
    pub homepage: Option<String>,
    /// Whether the server refused anonymous discovery with 401 or 403.
    pub auth_required: bool,
    /// Bounded public tool summaries read by the probe.
    pub tools: Vec<UrlToolView>,
    /// Total number of public tools read by the probe.
    pub tool_count: usize,
    /// RFC 9728 protected resource name, when published after an auth refusal.
    pub resource_name: Option<String>,
    /// RFC 9728 protected resource documentation link, when valid.
    pub resource_documentation: Option<String>,
}

/// What an Admin asks a URL install to record.
///
/// The plugin fields and the digest are the ones the preview answered. A
/// preview the caller did not confirm, or a URL whose metadata changed between
/// the two commands, produces another digest and is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct UrlInstallRequest {
    /// The exact inputs the preview answered.
    pub plugin: UrlPluginInput,
    /// The content digest the preview stated.
    pub expected_digest: String,
    /// The installed package digest the update started from, when replacing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_installed_digest: Option<String>,
}

/// One public directory entry a Space may preview and install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct DirectoryEntryView {
    /// The name the directory publishes.
    pub name: String,
    /// The version the directory publishes, when it publishes one.
    pub version: Option<String>,
    /// What the entry is, clipped.
    pub description: Option<String>,
    /// The directory's page or the service's homepage, when valid.
    pub homepage: Option<String>,
    /// The MCP endpoint: HTTPS with no credentials, query, or fragment.
    pub mcp_url: String,
    /// Fixed visible headers the directory configures; never credentials.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Whether the directory says the server needs a sign-in.
    pub auth_required: bool,
    /// Whether the MCP URL's host is the entry's own verified domain.
    pub first_party: bool,
    /// Whether the entry is published under a verified official namespace.
    pub official: bool,
}

/// The public directory entries one on-demand search found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct DirectorySearchView {
    /// The trimmed query the search was asked for.
    pub query: String,
    /// The entries that answered, in the directory's order.
    pub entries: Vec<DirectoryEntryView>,
    /// Whether some entry the directory answered is not in `entries`.
    pub truncated: bool,
}
