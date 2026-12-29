//! The Plugin commands: installing, previewing, browsing, listing, enabling,
//! and removing packages, and finishing the cleanup a removal owes.
//!
//! A package is read and validated before anything is recorded; the record
//! names its bytes by digest, and what a removal cleans lies outside the
//! record. Each handler validates the caller and returns what the client
//! should see; a command that is already recorded answers from its store.

use std::collections::{BTreeMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use neha::id::Id;
use neha::plugin::{
    DirectoryEntryView, DirectorySearchView, UrlInstallRequest, UrlPluginInput, UrlPreviewRequest,
    UrlPreviewView, UrlToolView,
};
use neha::record::{
    Author, EventDraft, EventKind, MAX_PLUGIN_SOURCE_BYTES, McpScope, McpTransport, SkillFile,
    SkillLibrary, SkillScript,
};
use serde_json::{Value, json};

use super::authority::{require_still_administers, still_administers};
use crate::error::ApiError;
use crate::identity::Account;
use crate::mcp::{HeaderClass, header_class};
use crate::package_index::InstalledPlugin;
use crate::plugins::{
    InlineMcpPluginSpec, Package, PackageAsset, PluginServerView, PluginSkillView, PluginView,
    Source, builtin_digest, builtin_update_needed, decode_stored_archive,
    directory_source_identity, encode_stored_archive, extract_archive, extract_archive_subdir,
    fetch_archive, index_source_identity, neha_version, normalize_plugin_name, parse_source,
    read_authorized_directory, repository_subdir_source_identity, synthesize_mcp_plugin,
    url_source_identity, validate,
};
use neha_blob::blobs::{Blobs, BlobsError};
use neha_record::state::State;
use neha_record_sql::store::SecretWrite;
use neha_space_api::responses::{
    PluginEnabledResult, PluginInstallResult, PluginInstallServer, PluginInstallSkill,
    PluginRemoveResult,
};

use super::{
    CommandContext, Outcome, append, append_with_secrets, json_error, recorded_outcome,
    replay_owned, store_error,
};

pub(super) mod conversation;

/// Maps a package reader failure to the answer its caller sees.
///
/// A source the Admin does not allow is forbidden; every other failure is the
/// package's own, so it is an invalid argument.
fn plugin_error(error: crate::plugins::PluginError) -> ApiError {
    match error {
        crate::plugins::PluginError::NotAllowed(_) => ApiError::forbidden(error.to_string()),
        error => ApiError::invalid_argument(error.to_string()),
    }
}

/// Why an installed Package's stored archive cannot be read.
#[derive(Debug)]
pub(super) enum InstalledPackageError {
    /// The File store has no archive for the package.
    Missing,
    /// The archive does not decode to the file map the record pins.
    Corrupt,
    /// The File store could not be read or written.
    Read(BlobsError),
}

impl std::fmt::Display for InstalledPackageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Missing => "the installed copy of the package is missing; install it again",
            Self::Corrupt => "the installed copy of the package does not match its recorded digest",
            Self::Read(_) => "the installed copy of the package cannot be read",
        })
    }
}

impl From<InstalledPackageError> for ApiError {
    fn from(error: InstalledPackageError) -> Self {
        match error {
            InstalledPackageError::Missing => ApiError::not_found(error.to_string()),
            InstalledPackageError::Corrupt => ApiError::internal(error.to_string()),
            InstalledPackageError::Read(error) => ApiError::from(error),
        }
    }
}

/// Reads and verifies one installed Package archive from the File store.
pub(super) async fn read_installed_archive(
    blobs: &Blobs,
    digest: &str,
) -> Result<BTreeMap<String, Vec<u8>>, InstalledPackageError> {
    let bytes = blobs.get_plugin_archive(digest).await.map_err(|error| {
        if error.is_missing() {
            InstalledPackageError::Missing
        } else if error.is_too_large() || error.is_incomplete() {
            InstalledPackageError::Corrupt
        } else {
            InstalledPackageError::Read(error)
        }
    })?;
    decode_installed_archive(&bytes, digest)
}

/// Decodes one stored archive and checks the Package digest the record pins.
fn decode_installed_archive(
    bytes: &[u8],
    digest: &str,
) -> Result<BTreeMap<String, Vec<u8>>, InstalledPackageError> {
    let files = decode_stored_archive(bytes).map_err(|_| InstalledPackageError::Corrupt)?;
    if crate::plugins::digest(&files) != digest {
        return Err(InstalledPackageError::Corrupt);
    }

    Ok(files)
}

/// The most skipped lines one package report carries.
///
/// The record keeps the same report, so the bound matches the record's.
pub(super) const MAX_REPORT_SKIPPED_LINES: usize = neha::record::MAX_PLUGIN_SKIPPED_LINES;
/// The most bytes one reported skipped line carries.
pub(super) const MAX_REPORT_SKIPPED_LINE_BYTES: usize = 400;
/// The most bytes one package page's answer may carry.
///
/// A command frame is [`neha::surface::MAX_FRAME_BYTES`], and the answer rides
/// inside it with the protocol's envelope; this leaves that envelope room.
const MAX_PACKAGE_VIEW_BYTES: usize = 800 * 1024;
/// The most bytes a package page shows of its description.
const MAX_VIEW_DESCRIPTION_BYTES: usize = 4_000;
/// The most bytes a package page shows of its author.
const MAX_VIEW_AUTHOR_BYTES: usize = 200;
/// The most bytes a package page shows of one skill's description.
const MAX_VIEW_SKILL_DESCRIPTION_BYTES: usize = 512;
/// The most installed packages one list reads archives for icons from.
pub(super) const MAX_LIST_ICON_ARCHIVES: usize = 32;
/// The most icon bytes one list loads across its packages.
pub(super) const MAX_LIST_ICON_BYTES: usize = 2 * 1024 * 1024;
/// The most tool summaries a URL preview states.
const MAX_PREVIEW_TOOLS: usize = 20;
/// The most characters one previewed tool name may carry.
const MAX_PREVIEW_TOOL_NAME_CHARS: usize = 128;
/// The most characters one previewed tool description may carry.
const MAX_PREVIEW_TOOL_DESCRIPTION_CHARS: usize = 200;
/// The most characters one previewed description or resource name may carry.
pub(super) const MAX_PREVIEW_TEXT_CHARS: usize = 500;

/// Clips probed public tools to the preview frame budget.
pub(super) fn preview_url_tools(tools: &[crate::discovery::RemoteTool]) -> Vec<UrlToolView> {
    tools
        .iter()
        .take(MAX_PREVIEW_TOOLS)
        .map(|tool| UrlToolView {
            name: clip_chars(&tool.name, MAX_PREVIEW_TOOL_NAME_CHARS),
            description: clip_chars(&tool.description, MAX_PREVIEW_TOOL_DESCRIPTION_CHARS),
        })
        .collect()
}
/// The most bytes a plugin version may carry, matching the record's bound.
const MAX_PLUGIN_VERSION_BYTES: usize = 128;

/// Returns at most `max_bytes` of the text, cut at a character boundary.
fn clip_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut clipped = text[..end].to_owned();
    clipped.push('…');

    clipped
}

/// Bounds one package's skipped report to what a report and the record carry.
///
/// The bound is one rule for the install's answer, the preview's answer, and
/// the record: a package that trips many parts reports the first ones and how
/// many the report left out, so no answer can outgrow its frame.
pub(super) fn bound_skipped(skipped: Vec<String>) -> Vec<String> {
    let mut bounded: Vec<String> = skipped
        .into_iter()
        .map(|line| {
            // A report line can quote package data, and the record holds no
            // control character: a newline in a refused address becomes a
            // space rather than an event the record refuses.
            let line: String = line
                .chars()
                .map(|character| {
                    if character.is_control() {
                        ' '
                    } else {
                        character
                    }
                })
                .collect();
            let line = line.trim();
            if line.is_empty() {
                "a part was skipped".to_owned()
            } else {
                clip_bytes(line, MAX_REPORT_SKIPPED_LINE_BYTES)
            }
        })
        .collect();
    if bounded.len() > MAX_REPORT_SKIPPED_LINES {
        let left_out = bounded.len() - (MAX_REPORT_SKIPPED_LINES - 1);
        bounded.truncate(MAX_REPORT_SKIPPED_LINES - 1);
        bounded.push(format!("and {left_out} more skipped parts"));
    }

    bounded
}

/// Returns one package view as a command answer, dropping images that would
/// push the answer past what a frame carries.
///
/// The images are the largest part of a page and the least essential: a page
/// whose facts, contents, and skipped report already approach the frame shows
/// them without its preview image, and then without its icon.
pub(super) fn view_outcome(view: PluginView) -> Result<Outcome, ApiError> {
    let mut view = view;
    for drop in 0..3 {
        let result = serde_json::to_value(&view)
            .map_err(|_| ApiError::internal("the package view is not serializable"))?;
        let size = serde_json::to_string(&result)
            .map_err(|_| ApiError::internal("the package view is not serializable"))?
            .len();
        if size <= MAX_PACKAGE_VIEW_BYTES {
            return Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        match drop {
            0 => view.preview = None,
            1 => view.icon = None,
            _ => break,
        }
    }

    Err(ApiError::invalid_argument(
        "the package's page is too large to show; its contents are smaller than a page",
    ))
}

/// One package read from its source, before any part of it is recorded.
pub(super) struct ReadPackage {
    /// The source, trimmed, as the record names it.
    source: String,
    /// The exact index, repository, or directory identity it came from.
    source_identity: String,
    /// The commit it was fetched at, when it came from a repository.
    commit: Option<String>,
    /// The package's files, by package-relative path.
    files: BTreeMap<String, Vec<u8>>,
    /// The package, read and validated.
    package: Package,
    /// The digest of the package's bytes.
    digest: String,
    /// The version the record can hold, when the manifest names one.
    version: Option<String>,
    /// What reading and validation reported and ignored.
    skipped: Vec<String>,
}

impl ReadPackage {
    /// Whether the Space's Neha version is inside the package's declared range.
    fn compatible(&self) -> bool {
        self.package.supports(&neha_version())
    }

    /// States this package as the client and the CLI show it.
    ///
    /// A page clips the manifest text it shows: the record bounds the name and
    /// source, and a description or homepage is package data of any length. The
    /// skipped report and the skills are already bounded by their own rules.
    fn view(
        &self,
        plugin: Option<Id>,
        enabled: Option<bool>,
        servers: Vec<PluginServerView>,
        skills: Vec<PluginSkillView>,
        skipped: Vec<String>,
    ) -> PluginView {
        PluginView {
            plugin,
            enabled,
            name: self.package.manifest.name.clone(),
            version: self.version.clone(),
            description: self
                .package
                .manifest
                .description
                .as_deref()
                .map(|text| clip_bytes(text, MAX_VIEW_DESCRIPTION_BYTES)),
            author: self
                .package
                .manifest
                .author
                .as_deref()
                .map(|text| clip_bytes(text, MAX_VIEW_AUTHOR_BYTES)),
            // A homepage is a destination, not prose: clipping it would link
            // an address the package never declared. The read keeps one only
            // whole, and reports the one it leaves out.
            homepage: self.package.manifest.homepage.clone(),
            digest: self.digest.clone(),
            commit: self.commit.clone(),
            source: self.source.clone(),
            engines: self.package.engines.as_ref().map(ToString::to_string),
            compatible: self.compatible(),
            icon: package_asset_data_url(self.package.icon.as_ref(), &self.files),
            preview: package_asset_data_url(self.package.preview.as_ref(), &self.files),
            servers,
            skills,
            setup: self.package.setup.clone(),
            skipped,
        }
    }
}

/// Reads and validates one package from a source the Admin allowed.
///
/// This is the one path an install and a preview both read a package through,
/// so a preview shows what an install would bring. It reads or fetches outside
/// the library lock, so a stalled archive body does not hold the Space's
/// libraries for the request's whole timeout.
async fn read_package(context: &CommandContext<'_>, source: &str) -> Result<ReadPackage, ApiError> {
    let source = source.trim().to_owned();
    // The record names the source, so it must be one the record holds. The
    // allow list is a prefix rule, so a source may carry trailing bytes the
    // record cannot: refuse rather than record part of it.
    if source.len() > MAX_PLUGIN_SOURCE_BYTES || source.chars().any(char::is_control) {
        return Err(ApiError::invalid_argument(
            "a package source is at most 4096 printable bytes",
        ));
    }
    let parsed = parse_source(&source).map_err(plugin_error)?;
    let deployment = context.deployment_plugins().await?;
    let sources = &deployment.plugins.sources;
    let mut skipped = Vec::new();
    let files = match &parsed {
        // A directory source is authorized and read as one decision: the bytes
        // that are read are the bytes the allow list decided about.
        Source::Directory { path } => {
            read_authorized_directory(path, sources, &mut skipped).map_err(plugin_error)?
        }
        Source::Repository { subdir, .. } => {
            // What the Space may install from is the loader's one decision, and
            // it is checked before anything is fetched: a refused source costs
            // no request.
            crate::plugins::authorize_source(&parsed, sources).map_err(plugin_error)?;
            let bytes = fetch_archive(&parsed, sources, &context.config().policy.security)
                .await
                .map_err(plugin_error)?;
            // A `#subdir` source selects the package under that directory of
            // the archive; the loader keeps the wrapper-strip and selection
            // rules in one place.
            extract_archive_subdir(&bytes, subdir.as_deref(), &mut skipped).map_err(plugin_error)?
        }
    };
    let package = validate(&files).map_err(plugin_error)?;
    let digest = crate::plugins::digest(&files);
    skipped.extend(package.skipped.clone());
    // A version the record cannot hold is reported and dropped; the package
    // still installs, as with every other part a package may get wrong.
    let version = record_version(package.manifest.version.as_deref(), &mut skipped);
    let commit = match &parsed {
        Source::Repository { commit, .. } => Some(commit.clone()),
        Source::Directory { .. } => None,
    };
    let source_identity = match &parsed {
        Source::Repository { url, subdir, .. } => {
            repository_subdir_source_identity(url, subdir.as_deref())
        }
        Source::Directory { .. } => directory_source_identity(&source),
    };

    Ok(ReadPackage {
        source,
        source_identity,
        commit,
        files,
        package,
        digest,
        version,
        skipped,
    })
}

/// What the page an Admin confirmed showed, and an install must find again.
#[derive(Clone, Copy)]
pub(super) struct PackagePin<'a> {
    /// The package content digest the page stated.
    digest: &'a str,
    /// The archive address the page stated.
    source: &'a str,
}

/// Reads one package an index names, checked against the index's digest.
///
/// The index must be exactly one the Admin configured, or the enabled built-in
/// official directory, and the name is one key of an install. A remote archive
/// path is resolved below the index's base, fetched, and checked against the
/// digest the index names before its bytes are read as a package. Built-in
/// files come straight from the binary and take the same validation, naming,
/// digest, and pin checks. A fetch or check the caller cannot see the cause of
/// is answered as an invalid argument and never as an internal failure.
///
/// The index entry and the package's manifest must name the same package. When
/// the caller read the package before, the content digest it showed is a
/// precondition: a changed entry, a changed archive, or an index that was
/// refreshed in between is refused rather than installed.
pub(super) async fn read_index_package(
    context: &CommandContext<'_>,
    index: &str,
    name: &str,
    pin: Option<PackagePin<'_>>,
) -> Result<ReadPackage, ApiError> {
    let deployment = context.deployment_plugins().await?;
    let plugins = &deployment.plugins;
    let builtin = index == crate::builtin_plugins::OFFICIAL;
    let index = if builtin {
        if !plugins.builtin_index {
            return Err(ApiError::invalid_argument(
                "the index is not one an Admin allows",
            ));
        }
        crate::builtin_plugins::OFFICIAL
    } else {
        // Two spellings of one base name one index: match the normalized base
        // key the configuration compares, then use the configured spelling for
        // the fetch, cache, and installed source identity so every read agrees.
        let key = crate::package_index::parse_base(index)
            .map(|base| crate::package_index::base_key(&base))
            .map_err(|_| ApiError::invalid_argument("the index is not one an Admin allows"))?;
        let Some(allowed) = plugins.indexes.iter().find(|allowed| {
            crate::package_index::parse_base(allowed)
                .map(|base| crate::package_index::base_key(&base))
                .unwrap_or_else(|_| crate::package_index::base_key(allowed))
                == key
        }) else {
            return Err(ApiError::invalid_argument(
                "the index is not one an Admin allows",
            ));
        };
        allowed.as_str()
    };
    if !crate::package_index::valid_package_name(name) {
        return Err(ApiError::invalid_argument(
            "a package name is 1 to 64 printable bytes",
        ));
    }
    if builtin {
        if plugins.hidden_builtins.iter().any(|hidden| hidden == name) {
            return Err(ApiError::not_found("the index offers no such package"));
        }
        if crate::builtin_plugins::find(name).is_none() {
            return Err(ApiError::not_found("the index offers no such package"));
        }
        // A built-in package has one source identity: the directory URI. An
        // archive URL cannot pin it, even when its content digest is right.
        if let Some(pin) = pin
            && pin.source != crate::builtin_plugins::OFFICIAL
        {
            return Err(ApiError::invalid_argument(
                "the package's source changed since it was previewed; review it again before installing",
            ));
        }
        let read = read_builtin_package(name)?;
        if let Some(pin) = pin
            && pin.digest != read.digest
        {
            return Err(ApiError::invalid_argument(
                "the package changed since it was previewed; review it again before installing",
            ));
        }

        return Ok(read);
    }
    // The same read a browse would show, from the cache when it is fresh: an
    // index that answered a moment ago is the index an install reads.
    let (document, _) = context
        .plugin_indexes()
        .document(index, false, context.config().policy.security.clone())
        .await
        .map_err(ApiError::invalid_argument)?;
    let Some(entry) = document
        .packages
        .iter()
        .find(|package| package.name == name)
    else {
        return Err(ApiError::not_found("the index offers no such package"));
    };
    // A version 2 entry may name one inline MCP server instead of an archive.
    // It becomes the same standard package an archive would, synthesized from
    // the entry's own fields; the preview and the install read it through this
    // one function, so both name the same digest and source.
    let (archive, sha256) = match &entry.payload {
        crate::package_index::IndexPayload::Mcp(server) => {
            return read_inline_index_package(index, name, entry, server, pin);
        }
        crate::package_index::IndexPayload::Archive { archive, sha256 } => (archive, sha256),
    };
    let archive = crate::package_index::resolve_archive(index, archive)
        .map_err(ApiError::invalid_argument)?;
    // The page the Admin confirmed named the source the bytes came from. A
    // refreshed index that moved the same content to another address is refused
    // rather than recorded under an address the page did not show.
    if let Some(pin) = pin
        && pin.source != archive.as_str()
    {
        return Err(ApiError::invalid_argument(
            "the package's source changed since it was previewed; review it again before installing",
        ));
    }
    let bytes = crate::package_index::fetch_index_archive(
        &archive,
        sha256,
        context.config().policy.security.clone(),
    )
    .await
    .map_err(ApiError::invalid_argument)?;
    let mut skipped = Vec::new();
    let files = extract_archive(&bytes, &mut skipped).map_err(plugin_error)?;
    let package = validate(&files).map_err(plugin_error)?;
    // The index and the package must name the same package: an entry that
    // describes one name while its archive names another could replace an
    // installed package the Admin did not choose.
    if package.manifest.name != name {
        return Err(ApiError::invalid_argument(format!(
            "the index lists a package named `{name}`, and its archive names `{}`",
            package.manifest.name
        )));
    }
    let digest = crate::plugins::digest(&files);
    // The preview the Admin confirmed named a content digest. A changed entry,
    // a changed archive, or a refreshed index that answered another version is
    // refused before it can become what the record pins.
    if let Some(pin) = pin
        && pin.digest != digest
    {
        return Err(ApiError::invalid_argument(
            "the package changed since it was previewed; review it again before installing",
        ));
    }
    skipped.extend(package.skipped.clone());
    // A version the record cannot hold is reported and dropped, exactly as a
    // package read from a source is; the index's own version is a display fact
    // and is not what the record names.
    let version = record_version(package.manifest.version.as_deref(), &mut skipped);

    Ok(ReadPackage {
        // The record names the address the bytes came from: the archive URL,
        // resolved under the index's base, not the index itself.
        source: archive.to_string(),
        // The identity is the exact configured index string, not the archive
        // address that changes between versions.
        source_identity: index_source_identity(index),
        commit: None,
        files,
        package,
        digest,
        version,
        skipped,
    })
}

/// Reads one inline MCP index entry as the package it synthesizes.
///
/// The entry names a server instead of an archive. Synthesis answers the
/// standard Agent Plugins file map the rest of the install path already takes,
/// so the entry becomes an ordinary installed Plugin with zero new record
/// events: its one server is `mcp`, and the preview and install both compute
/// the same content digest from the entry's own fields.
///
/// The page the Admin confirmed named the server's URL and content digest. A
/// refreshed index that moved the URL, or changed the headers or any other
/// field, is refused rather than installed under bytes the page did not show.
fn read_inline_index_package(
    index: &str,
    name: &str,
    entry: &crate::package_index::IndexPackage,
    server: &crate::package_index::InlineMcpServer,
    pin: Option<PackagePin<'_>>,
) -> Result<ReadPackage, ApiError> {
    // The page the Admin confirmed named the URL the server runs at. A
    // refreshed index that moved the entry to another URL is refused rather
    // than recorded under an address the page did not show.
    if let Some(pin) = pin
        && pin.source != server.url
    {
        return Err(ApiError::invalid_argument(
            "the package's source changed since it was previewed; review it again before installing",
        ));
    }
    // The entry's name is the install key and the package's manifest name. It
    // must already be written the way synthesis normalizes a name, so the
    // found entry and the installed package name the same package.
    let normalized = normalize_plugin_name(name).map_err(|reason| {
        ApiError::invalid_argument(format!(
            "the index entry `{name}` is not a usable plugin name: {reason}"
        ))
    })?;
    if normalized != name {
        return Err(ApiError::invalid_argument(format!(
            "the index entry `{name}` is not a usable plugin name: it must be written as \
             `{normalized}`"
        )));
    }
    let spec = InlineMcpPluginSpec {
        name: name.to_owned(),
        version: entry.version.clone(),
        description: entry.description.clone(),
        homepage: entry.homepage.clone(),
        url: server.url.clone(),
        headers: server.headers.clone(),
        auth_required: server.auth_required,
        icon: entry
            .icon
            .as_ref()
            .map(crate::package_index::IndexIcon::asset),
    };
    let files = synthesize_mcp_plugin(&spec)
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let package = validate(&files).map_err(plugin_error)?;
    if package.manifest.name != name {
        return Err(ApiError::invalid_argument(format!(
            "the index lists a package named `{name}`, and its inline MCP entry names `{}`",
            package.manifest.name
        )));
    }
    let digest = crate::plugins::digest(&files);
    // The preview the Admin confirmed named a content digest. A changed entry,
    // a changed icon, or a refreshed index that answers another field is
    // refused before it can become what the record pins.
    if let Some(pin) = pin
        && pin.digest != digest
    {
        return Err(ApiError::invalid_argument(
            "the package changed since it was previewed; review it again before installing",
        ));
    }
    let mut skipped = Vec::new();
    skipped.extend(package.skipped.clone());
    // A version the record cannot hold is reported and dropped, exactly as a
    // package read from a source or an archive index entry is. The synthesized
    // manifest always declares a version, defaulting to "1.0.0".
    let version = record_version(package.manifest.version.as_deref(), &mut skipped);

    Ok(ReadPackage {
        // The record names the server's endpoint: it is what the synthesized
        // package reaches, and what a preview names as its source.
        source: server.url.clone(),
        // The identity is the exact configured index string, not the server
        // URL that can change between entries.
        source_identity: index_source_identity(index),
        commit: None,
        files,
        package,
        digest,
        version,
        skipped,
    })
}

/// Returns the manifest's version when the record can hold it, reporting one it
/// cannot.
fn record_version(version: Option<&str>, skipped: &mut Vec<String>) -> Option<String> {
    match version {
        Some(version)
            if version.is_empty()
                || version.len() > 128
                || version.chars().any(char::is_control) =>
        {
            skipped.push(
                "plugin.json: the `version` field is not short printable text, so it is not kept"
                    .to_owned(),
            );
            None
        }
        version => version.map(str::to_owned),
    }
}

/// Reads and validates one package the built-in official directory embeds.
///
/// A built-in package carries no version of its own: the record stamps the
/// current Neha release version, while the content digest decides whether an
/// installed copy is stale. The interactive install path and the startup sync
/// share this one read, so both see the same files, digest, and version.
fn read_builtin_package(name: &str) -> Result<ReadPackage, ApiError> {
    let Some(builtin) = crate::builtin_plugins::find(name) else {
        return Err(ApiError::not_found("the index offers no such package"));
    };
    let files = crate::builtin_plugins::files(builtin);
    let package = validate(&files).map_err(plugin_error)?;
    if package.manifest.name != name {
        return Err(ApiError::invalid_argument(format!(
            "the index lists a package named `{name}`, and its archive names `{}`",
            package.manifest.name
        )));
    }
    let mut skipped = Vec::new();
    skipped.extend(package.skipped.clone());
    let digest = crate::plugins::digest(&files);

    Ok(ReadPackage {
        source: crate::builtin_plugins::OFFICIAL.to_owned(),
        source_identity: crate::builtin_plugins::OFFICIAL.to_owned(),
        commit: None,
        files,
        package,
        digest,
        version: Some(crate::builtin_plugins::VERSION.to_owned()),
        skipped,
    })
}

/// States the servers one plan keeps, as a package view lists them.
fn declared_servers(servers: &[crate::plugins::PackageServer]) -> Vec<PluginServerView> {
    servers
        .iter()
        .map(|server| {
            let crate::plugins::PackageTransport::Http { url, .. } = &server.transport;
            PluginServerView {
                server: None,
                name: server.name.clone(),
                transport: "streamable-http".to_owned(),
                url: Some(url.clone()),
                command: None,
            }
        })
        .collect()
}

/// States the skills one plan keeps, as a package view lists them.
fn declared_skills(skills: &[crate::plugins::PackageSkill]) -> Vec<PluginSkillView> {
    skills
        .iter()
        .map(|skill| PluginSkillView {
            skill: None,
            name: skill.name.clone(),
            description: clip_bytes(&skill.description, MAX_VIEW_SKILL_DESCRIPTION_BYTES),
        })
        .collect()
}

/// Returns one package image as the data URL the client loads.
///
/// The path was checked against the package's file map when the package was
/// read, so a missing entry is the package changing under the reader and the
/// image is simply left out.
fn package_asset_data_url(
    asset: Option<&PackageAsset>,
    files: &BTreeMap<String, Vec<u8>>,
) -> Option<String> {
    let asset = asset?;
    let bytes = files.get(&asset.path)?;
    let mut url = String::with_capacity(32 + bytes.len().div_ceil(3) * 4);
    url.push_str("data:");
    url.push_str(asset.media_type());
    url.push_str(";base64,");
    url.push_str(&BASE64_STANDARD.encode(bytes));

    Some(url)
}

/// One package's plan against what the Space holds now.
struct PackagePlan {
    /// The servers the install would register.
    servers: Vec<crate::plugins::PackageServer>,
    /// The skills the install would add.
    skills: Vec<crate::plugins::PackageSkill>,
    /// The parts the install would skip, one line each.
    skipped: Vec<String>,
}

/// Plans what an install of this package would add to the Space.
///
/// The plan applies every check that needs the Space's current state: a server
/// or skill name already taken, a header that could carry a credential, an
/// address the record refuses, and the Space's server limit. A preview shows
/// the plan, and an install applies it again under the library lock, so both
/// answer the same question against the state they read.
fn plan_package(
    state: &State,
    package: &Package,
    replaced: Option<&neha_record::state::PluginView>,
    mut skipped: Vec<String>,
) -> Result<PackagePlan, ApiError> {
    let belongs_to_replaced =
        |plugin: Option<Id>| replaced.is_some_and(|view| plugin == Some(view.plugin));
    let mut server_names: HashSet<String> = state
        .mcps
        .iter()
        .filter(|view| !belongs_to_replaced(view.plugin))
        .map(|view| view.name.clone())
        .collect();
    let mut skill_names: HashSet<String> = state
        .skills
        .iter()
        .filter(|view| view.library == SkillLibrary::Space)
        .filter(|view| !belongs_to_replaced(view.plugin))
        .map(|view| view.name.clone())
        .collect();
    let mut servers = Vec::with_capacity(package.servers.len());
    for mut server in package.servers.clone() {
        if server_names.contains(&server.name) {
            skipped.push(format!(
                "mcp.json: the server `{}` is skipped because the Space already holds a server \
                 named `{}`",
                server.key, server.name
            ));
            continue;
        }
        // A header that could carry a credential keeps the whole server out of
        // the record: the loader checks a header's shape, and the command
        // decides which names the Space sends. The report names the header and
        // never its value.
        let crate::plugins::PackageTransport::Http { url, headers } = &mut server.transport;
        if let Some(header) = headers.keys().find_map(|name| {
            matches!(header_class(name), Some(HeaderClass::Credential)).then(|| name.clone())
        }) {
            skipped.push(format!(
                "mcp.json: the server `{}` is skipped because it configures the `{header}` header, \
                 which could carry a credential",
                server.key
            ));
            continue;
        }
        // The package schema admits addresses the record refuses, and a server
        // the record cannot hold must not fail the whole package.
        if !neha::record::McpServerAdded::valid_url(url) {
            skipped.push(format!(
                "mcp.json: the server `{}` names an address this Space cannot call: {url}",
                server.key
            ));
            continue;
        }
        // A header the client owns is dropped with a report: the record holds
        // visible data, and the client supplies this one itself.
        let generated: Vec<String> = headers
            .keys()
            .filter(|name| matches!(header_class(name), Some(HeaderClass::Generated)))
            .cloned()
            .collect();
        for header in generated {
            headers.remove(&header);
            skipped.push(format!(
                "mcp.json: the server `{}` drops the `{header}` header it configures, because \
                 the Space sets that header itself",
                server.key
            ));
        }
        server_names.insert(server.name.clone());
        servers.push(server);
    }
    let mut skills = Vec::with_capacity(package.skills.len());
    for skill in package.skills.clone() {
        if skill_names.contains(&skill.name) {
            skipped.push(format!(
                "skills/{}: the skill `{}` is skipped because the Space's library already holds \
                 that name",
                skill.directory, skill.name
            ));
            continue;
        }
        skill_names.insert(skill.name.clone());
        skills.push(skill);
    }
    // The server limit would make the projection refuse the appended events;
    // refuse the install with a clear answer before anything is written instead.
    let freed = replaced.map_or(0, |old| {
        state
            .mcps
            .iter()
            .filter(|view| view.plugin == Some(old.plugin))
            .count()
    });
    if state.mcps.len().saturating_sub(freed) + servers.len() > neha_record::state::MAX_MCP_SERVERS
    {
        return Err(ApiError::invalid_argument(format!(
            "a Space connects at most {} MCP servers; this package cannot be installed now",
            neha_record::state::MAX_MCP_SERVERS
        )));
    }

    Ok(PackagePlan {
        servers,
        skills,
        skipped,
    })
}

/// Reads one installed package and what it brought.
pub(super) async fn plugin_detail(
    context: &CommandContext<'_>,
    account: &Account,
    plugin: Id,
) -> Result<Outcome, ApiError> {
    let (recorded, servers, skills) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let recorded = state
            .plugins
            .iter()
            .find(|package| package.plugin == plugin)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such package"))?;
        let servers = recorded
            .servers
            .iter()
            .filter_map(|server| state.mcp(*server))
            .map(|server| {
                let mut row = PluginServerView {
                    server: Some(server.server),
                    name: server.name.clone(),
                    transport: "streamable-http".to_owned(),
                    url: server.url.clone(),
                    command: None,
                };
                if server.url.is_none() {
                    row.transport = "stdio".to_owned();
                    row.command = server.command.clone();
                }
                row
            })
            .collect();
        let skills = recorded
            .skills
            .iter()
            .filter_map(|skill| state.skill(*skill))
            .map(|skill| PluginSkillView {
                skill: Some(skill.id),
                name: skill.name.clone(),
                description: clip_bytes(&skill.description, MAX_VIEW_SKILL_DESCRIPTION_BYTES),
            })
            .collect();
        (recorded, servers, skills)
    };

    // The page reads the stored archive and checks the Package digest before
    // it renders anything from the file map.
    let files = read_installed_archive(context.blobs(), &recorded.digest).await?;
    let digest = recorded.digest.clone();
    let package = validate(&files).map_err(plugin_error)?;
    if package.manifest.name != recorded.name {
        return Err(ApiError::internal(
            "the installed copy of the package names another package",
        ));
    }
    let read = ReadPackage {
        source: recorded.source.clone(),
        // Detail reads already-installed bytes. An old record has no identity,
        // and this value is neither exposed nor installed again.
        source_identity: recorded.source_identity.clone().unwrap_or_default(),
        commit: recorded.commit.clone(),
        files,
        package,
        digest,
        version: recorded.version.clone(),
        skipped: recorded.skipped.clone(),
    };
    // The Admin sees the install's own report. A report can name a private
    // server or skill the install collided with, so a Member gets no report.
    let skipped = if account.is_admin {
        recorded.skipped.clone()
    } else {
        Vec::new()
    };
    let view = read.view(
        Some(recorded.plugin),
        Some(recorded.enabled),
        servers,
        skills,
        skipped,
    );

    view_outcome(view)
}

/// Reads a package from a source without installing it.
///
/// The preview runs the install's read, validation, and plan: it records no
/// event, writes no package, and starts nothing. It answers what the install
/// would bring now, so a caller can show that before the Admin installs the
/// package; the install plans again against the state it writes to.
pub(super) async fn plugin_preview(
    context: &CommandContext<'_>,
    account: &Account,
    source: String,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin previews a package"));
    }
    let read = read_package(context, &source).await;
    // The read's answer, refused or not, is the Admins' data. Ask again before
    // forwarding it: another Admin may have changed the role while it read.
    require_still_administers(context, account, "only the Admin previews a package")?;
    preview_read(context, read?).await
}

/// Reads a package from an index without installing it.
///
/// The package is fetched from the index and checked against its digest, then
/// an Admin sees the plan an install would apply. A Member sees only what the
/// package declares, without conflicts inferred from other users' private
/// servers or skills. Nothing is recorded and no package is written.
pub(super) async fn plugin_preview_index(
    context: &CommandContext<'_>,
    account: &Account,
    index: String,
    name: String,
) -> Result<Outcome, ApiError> {
    let read = read_index_package(context, &index, &name, None).await?;
    // The fetch can outlive the role that admitted it. Only the current Admin
    // sees conflicts derived from the Space's private libraries.
    if still_administers(context, account)? {
        preview_read(context, read).await
    } else {
        preview_declared(read)
    }
}

/// Answers a preview of one package that was already read.
///
/// The plan is the one an install would apply: it is made against the state the
/// preview reads, and the install plans again against the state it writes to.
async fn preview_read(
    context: &CommandContext<'_>,
    read: ReadPackage,
) -> Result<Outcome, ApiError> {
    let deployment = context.deployment_plugins().await?;
    let name = read.package.manifest.name.clone();
    let (plan, old_servers, align_components) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let replaced = state.plugins.iter().find(|view| view.name == name);
        let align_components = replaced.is_some_and(|old| {
            old.source_identity.as_deref() == Some(read.source_identity.as_str())
        });
        let old_servers: Vec<neha_record::state::McpServerView> = replaced
            .map(|plugin| {
                state
                    .mcps
                    .iter()
                    .filter(|server| server.plugin == Some(plugin.plugin))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let plan = plan_package(&state, &read.package, replaced, read.skipped.clone())?;
        (plan, old_servers, align_components)
    };
    check_package_allowed_mcp_domains(
        &deployment.allowed_mcp_domains,
        &plan.servers,
        &old_servers,
        align_components,
    )?;
    let view = read.view(
        None,
        None,
        declared_servers(&plan.servers),
        declared_skills(&plan.skills),
        bound_skipped(plan.skipped),
    );
    view_outcome(view)
}

/// States what one read package's install would bring now, as a package page.
///
/// The plan is made against the state the preview reads; the install plans
/// again against the state it writes to.
fn planned_view(context: &CommandContext<'_>, read: ReadPackage) -> Result<PluginView, ApiError> {
    let name = read.package.manifest.name.clone();
    let plan = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let replaced = state.plugins.iter().find(|view| view.name == name);
        plan_package(&state, &read.package, replaced, read.skipped.clone())?
    };
    let view = read.view(
        None,
        None,
        declared_servers(&plan.servers),
        declared_skills(&plan.skills),
        bound_skipped(plan.skipped),
    );

    Ok(view)
}

/// Answers an index preview without consulting the Space's libraries.
///
/// The full plan names conflicts with servers and skills the Space holds,
/// including another User's private resources. A Member's read-only preview
/// therefore states only the package's own contents and loader report.
fn preview_declared(read: ReadPackage) -> Result<Outcome, ApiError> {
    let view = read.view(
        None,
        None,
        declared_servers(&read.package.servers),
        declared_skills(&read.package.skills),
        bound_skipped(read.skipped.clone()),
    );

    view_outcome(view)
}

/// Returns at most `max_chars` characters, cut at a character boundary.
fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Clips and flattens one preview-supplied piece of display text.
///
/// Control characters are dropped, runs of whitespace become one space, and
/// the text is clipped to `max_chars`; empty text is `None`. The server's own
/// discovery applies the same rule, so a directory hint and a probe answer read
/// the same way.
pub(super) fn clean_preview_text(text: &str, max_chars: usize) -> Option<String> {
    neha::record::clean_display_text(text, max_chars)
}

/// Enforces the Deployment's policy on a URL preview or install.
///
/// When the Operator disables custom MCP URLs, a manual URL is refused and
/// only an address the public directory actually offers may pass: the caller's
/// `from_public_directory` claim is checked against a fresh directory search
/// by [`verify_directory_provenance`], and only while the directory itself is
/// enabled.
pub(super) fn check_url_policy(
    plugins: &crate::config::PluginsConfig,
    from_public_directory: bool,
) -> Result<(), ApiError> {
    if plugins.allow_custom_mcp_urls {
        return Ok(());
    }
    if !from_public_directory {
        return Err(ApiError::forbidden(
            "this Deployment does not allow adding a custom MCP URL",
        ));
    }
    if plugins.public_directory_kind.is_none() {
        return Err(ApiError::forbidden(
            "this Deployment does not enable a public MCP directory",
        ));
    }

    Ok(())
}

/// The most directory searches one provenance check sends.
const MAX_PROVENANCE_SEARCHES: usize = 3;
/// The most characters one provenance query carries.
const MAX_PROVENANCE_QUERY_CHARS: usize = 200;

/// Returns the queries a directory provenance check searches.
///
/// The hint a caller carried, the endpoint's host, and the plugin name, each
/// trimmed, at least the directory's minimum length, deduplicated without case,
/// and at most three. They are only search words: the entry the directory
/// answers is what has to match the URL and headers.
pub(super) fn provenance_queries(hint: Option<&str>, url: &str, name: Option<&str>) -> Vec<String> {
    let host = reqwest::Url::parse(url.trim())
        .ok()
        .and_then(|address| address.host_str().map(str::to_owned));
    let mut queries: Vec<String> = Vec::new();
    for candidate in [hint, host.as_deref(), name].into_iter().flatten() {
        let trimmed = candidate.trim();
        if trimmed.chars().count() < crate::public_directory::MIN_QUERY_CHARS {
            continue;
        }
        let query = clip_chars(trimmed, MAX_PROVENANCE_QUERY_CHARS);
        if queries
            .iter()
            .any(|known| known.eq_ignore_ascii_case(query.as_str()))
        {
            continue;
        }
        queries.push(query);
        if queries.len() == MAX_PROVENANCE_SEARCHES {
            break;
        }
    }

    queries
}

/// Confirms that the configured public directory offers this exact URL and
/// its fixed headers, re-running the directory's search for the candidate
/// queries.
///
/// The directory is searched only while it is enabled. A URL the directory
/// does not return, other headers, or a directory that cannot be read are all
/// refused: the Space does not trust a client's provenance claim.
pub(super) async fn verify_directory_provenance(
    context: &CommandContext<'_>,
    plugins: &crate::config::PluginsConfig,
    url: &str,
    headers: &BTreeMap<String, String>,
    hint: Option<&str>,
    name: Option<&str>,
) -> Result<(), ApiError> {
    let Some(kind) = plugins.public_directory_kind else {
        return Err(ApiError::forbidden(
            "this Deployment does not enable a public MCP directory",
        ));
    };
    let base = plugins.public_directory_url.as_deref().unwrap_or_default();
    for query in provenance_queries(hint, url, name) {
        let entries =
            crate::public_directory::search(kind, base, &query, &context.config().policy.security)
                .await
                .map_err(|error| ApiError::forbidden(error.to_string()))?;
        if crate::public_directory::offers(&entries, url, headers) {
            return Ok(());
        }
    }

    Err(ApiError::forbidden(
        "the URL is not one the public MCP directory returned; review it in Discover before adding it",
    ))
}

/// Maps one discovery refusal to the answer its caller sees.
pub(super) fn discovery_error(error: crate::discovery::DiscoveryError) -> ApiError {
    use crate::discovery::DiscoveryError;

    match error {
        DiscoveryError::InvalidUrl => ApiError::invalid_argument(error.to_string()),
        DiscoveryError::PolicyRefused => ApiError::forbidden(error.to_string()),
        DiscoveryError::ClientUnavailable => ApiError::internal(error.to_string()),
    }
}

/// Maps one public directory search refusal to the answer its caller sees.
fn directory_search_error(error: crate::public_directory::DirectorySearchError) -> ApiError {
    use crate::public_directory::DirectorySearchError;

    match error {
        DirectorySearchError::PolicyRefused => ApiError::forbidden(error.to_string()),
        _ => ApiError::invalid_argument(error.to_string()),
    }
}

/// Returns one MCP endpoint URL in the stable canonical spelling used to
/// compare URL-addressed installs: lowercase host, no default port, and no
/// trailing slash. The caller's own spelling is what a preview probes and a
/// package records, because an OAuth resource identifier is compared exactly
/// (a root URL with a trailing slash is a different identifier). Text that is
/// not an address stays trimmed as written, so validation answers the same
/// refusal it did before.
fn canonical_mcp_url(raw: &str) -> String {
    crate::config::normalize_oauth_client_url(raw).unwrap_or_else(|| raw.trim().to_owned())
}

/// Resolves the inputs a URL preview synthesizes from.
///
/// The requested fields win when present, so a public directory entry's
/// published facts and an Admin's override both shape the package; a field
/// left out comes from what the server said about itself. The answer is the
/// exact input the install takes back, and the preview exposes it unchanged.
fn resolve_url_plugin(
    request: &UrlPreviewRequest,
    details: &crate::discovery::RemoteMcpDetails,
) -> Result<UrlPluginInput, ApiError> {
    // Keep the caller's spelling: the probe's OAuth resource identifier is
    // compared exactly, and the synthesized endpoint records what was read.
    let url = request.url.trim().to_owned();
    let name = match request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(raw) => normalize_plugin_name(raw).map_err(|reason| {
            ApiError::invalid_argument(format!(
                "the plugin name `{}` is not usable: {reason}",
                clip_bytes(raw, 64)
            ))
        })?,
        None => details.name.clone(),
    };
    let version = match request
        .version
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(text) => {
            if text.len() > MAX_PLUGIN_VERSION_BYTES || text.chars().any(char::is_control) {
                return Err(ApiError::invalid_argument(format!(
                    "the plugin version is at most {MAX_PLUGIN_VERSION_BYTES} printable bytes"
                )));
            }
            Some(text.to_owned())
        }
        None => details.version.clone(),
    };
    let description = request
        .description
        .as_deref()
        .and_then(|text| clean_preview_text(text, MAX_PREVIEW_TEXT_CHARS))
        .or_else(|| details.description.clone());
    let homepage = match request
        .homepage
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(text) => {
            if !crate::plugins::safe_homepage(text) {
                return Err(ApiError::invalid_argument(
                    "the plugin homepage is an http or https address with a host and no credentials",
                ));
            }
            Some(text.to_owned())
        }
        None => details.website_url.clone(),
    };
    let icon = details.icon.as_ref().map(|icon| {
        crate::package_index::IndexIcon {
            media_type: icon.media_type,
            bytes: icon.bytes.clone(),
        }
        .data_url()
    });

    Ok(UrlPluginInput {
        url,
        name,
        version,
        description,
        homepage,
        headers: request.headers.clone(),
        auth_required: request.auth_required.unwrap_or(details.auth_required),
        icon,
        from_public_directory: request.from_public_directory,
        directory_query: request
            .directory_query
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map(|query| clip_chars(query, MAX_PROVENANCE_QUERY_CHARS)),
    })
}

/// Reads one inline MCP URL input as the package synthesis produces.
///
/// The preview and the install both call this one function on the exact same
/// input fields, so a preview and its confirmed install answer the same digest
/// and the same package bytes. The icon a preview answered is read back through
/// the index icon rule; everything else is checked by synthesis and package
/// validation.
fn read_url_plugin(input: &UrlPluginInput) -> Result<ReadPackage, ApiError> {
    // Preserve the caller's endpoint spelling for the same OAuth resource
    // identity reason as the preview; identity/matching alone is canonical.
    let url = input.url.trim().to_owned();
    let normalized = normalize_plugin_name(&input.name).map_err(|reason| {
        ApiError::invalid_argument(format!(
            "the plugin name `{}` is not usable: {reason}",
            clip_bytes(&input.name, 64)
        ))
    })?;
    if normalized != input.name {
        return Err(ApiError::invalid_argument(format!(
            "the plugin name must be written as `{normalized}`"
        )));
    }
    let icon = match input.icon.as_deref() {
        Some(data_url) => Some(
            crate::package_index::icon_data_url(data_url)
                .ok_or_else(|| {
                    ApiError::invalid_argument(
                        "the plugin icon is not a base64 data:image URL of a safe image",
                    )
                })?
                .asset(),
        ),
        None => None,
    };
    let spec = InlineMcpPluginSpec {
        name: input.name.clone(),
        version: input.version.clone(),
        description: input.description.clone(),
        homepage: input.homepage.clone(),
        url: url.clone(),
        headers: input.headers.clone(),
        auth_required: input.auth_required,
        icon,
    };
    let files = synthesize_mcp_plugin(&spec)
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let package = validate(&files).map_err(plugin_error)?;
    if package.manifest.name != input.name {
        return Err(ApiError::invalid_argument(format!(
            "the plugin is named `{}` and its manifest names `{}`",
            clip_bytes(&input.name, 64),
            clip_bytes(&package.manifest.name, 64)
        )));
    }
    let source_identity = url_source_identity(&url).ok_or_else(|| {
        ApiError::invalid_argument(
            "an MCP server URL must be an https:// address, or http:// on a loopback address",
        )
    })?;
    let digest = crate::plugins::digest(&files);
    let mut skipped = Vec::new();
    skipped.extend(package.skipped.clone());
    let version = record_version(package.manifest.version.as_deref(), &mut skipped);

    Ok(ReadPackage {
        // The record names the endpoint: it is what the synthesized package
        // reaches, and what a preview names as its source.
        source: url,
        source_identity,
        commit: None,
        files,
        package,
        digest,
        version,
        skipped,
    })
}

/// Returns one URL preview as a command answer within one command frame.
///
/// The icon is the largest part of the answer and the least essential part of
/// its display; a preview whose package page would outgrow the frame drops the
/// duplicate icon copy a page renders, then the tool list. The install input
/// keeps its icon, because the digest names those bytes.
fn url_preview_outcome(mut view: UrlPreviewView) -> Result<Outcome, ApiError> {
    for drop in 0..4 {
        let result = serde_json::to_value(&view)
            .map_err(|_| ApiError::internal("the URL preview is not serializable"))?;
        let size = serde_json::to_string(&result)
            .map_err(|_| ApiError::internal("the URL preview is not serializable"))?
            .len();
        if size <= MAX_PACKAGE_VIEW_BYTES {
            return Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        match drop {
            0 => view.package.icon = None,
            1 => view.package.preview = None,
            2 => view.tools.clear(),
            _ => break,
        }
    }

    Err(ApiError::invalid_argument(
        "the URL preview is too large to show; its contents are smaller than a page",
    ))
}

/// Reads one inline MCP server URL and states what installing it would bring.
///
/// The probe is best effort and runs outside every lock, so a slow server
/// holds nothing while it answers; the synthesis and the plan then take the
/// same path an install does. Nothing is recorded and no package is written.
pub(super) async fn plugin_preview_url(
    context: &CommandContext<'_>,
    account: &Account,
    request: UrlPreviewRequest,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin previews a package"));
    }
    let deployment = context.deployment_plugins().await?;
    check_url_policy(&deployment.plugins, request.from_public_directory)?;
    let url = request.url.trim().to_owned();
    if !neha::record::McpServerAdded::valid_url(&url) {
        return Err(ApiError::invalid_argument(
            "an MCP server URL uses https:// (or http:// on loopback) with no query or fragment",
        ));
    }
    super::mcp::check_mcp_allowed_domain(&deployment.allowed_mcp_domains, &url)?;
    if !deployment.plugins.allow_custom_mcp_urls {
        verify_directory_provenance(
            context,
            &deployment.plugins,
            &request.url,
            &request.headers,
            request.directory_query.as_deref(),
            request.name.as_deref(),
        )
        .await?;
    }
    // Probe the caller's exact endpoint. Canonicalization is only for
    // comparing URL-equivalent servers; it must not rewrite a root resource
    // identifier (for example `https://host/` vs `https://host`).
    let details = crate::discovery::read_remote_mcp_details(
        &url,
        &context.config().policy.security,
        crate::discovery::DiscoveryOptions {
            allowed_domains: &deployment.allowed_mcp_domains,
            fetch_icon: true,
        },
    )
    .await
    .map_err(discovery_error)?;
    // The probe can outlive the role that admitted it. Ask again before
    // forwarding anything it found.
    require_still_administers(context, account, "only the Admin previews a package")?;
    let plugin = resolve_url_plugin(&request, &details)?;
    let read = read_url_plugin(&plugin)?;
    let package = planned_view(context, read)?;
    let tool_count = details.tools.len();
    let tools = preview_url_tools(&details.tools);
    let view = UrlPreviewView {
        package,
        plugin,
        tools,
        tool_count,
        resource_name: details
            .resource_name
            .as_deref()
            .and_then(|text| clean_preview_text(text, MAX_PREVIEW_TEXT_CHARS)),
        resource_documentation: details.resource_documentation.clone(),
    };

    url_preview_outcome(view)
}

/// Installs one inline MCP server whose preview was already read.
///
/// The preview's digest is a precondition: the inputs the caller confirms must
/// synthesize the bytes the preview showed, so a changed URL, name, version,
/// description, homepage, header, sign-in flag, or icon is refused rather than
/// installed. The install then takes the one pipeline every package takes, so
/// the Space records `PluginInstalled` and the package's server in the same
/// append, with no new event and no schema change.
pub(super) async fn plugin_install_url(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    request: UrlInstallRequest,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin installs a package"));
    }
    if let Some(outcome) = replay_install(context, account, command_id, &fingerprint).await? {
        require_still_administers(context, account, "only the Admin installs a package")?;
        return Ok(outcome);
    }
    let deployment = context.deployment_plugins().await?;
    check_url_policy(&deployment.plugins, request.plugin.from_public_directory)?;
    if !neha::record::McpServerAdded::valid_url(request.plugin.url.trim()) {
        return Err(ApiError::invalid_argument(
            "an MCP server URL uses https:// (or http:// on loopback) with no query or fragment",
        ));
    }
    super::mcp::check_mcp_allowed_domain(&deployment.allowed_mcp_domains, &request.plugin.url)?;
    if !deployment.plugins.allow_custom_mcp_urls {
        verify_directory_provenance(
            context,
            &deployment.plugins,
            &request.plugin.url,
            &request.plugin.headers,
            request.plugin.directory_query.as_deref(),
            Some(&request.plugin.name),
        )
        .await?;
    }
    require_still_administers(context, account, "only the Admin installs a package")?;
    let read = read_url_plugin(&request.plugin)?;
    if read.digest != request.expected_digest {
        return Err(ApiError::invalid_argument(
            "the package changed since it was previewed; review it again before installing",
        ));
    }

    install_read(
        context,
        account,
        command_id,
        fingerprint,
        read,
        None,
        request.expected_installed_digest,
    )
    .await
}

/// Searches the Deployment's enabled public MCP directory on demand.
///
/// Nothing is fetched while a page opens: the Deployment's directory is only
/// named in the browse view, and this command is what a reader explicitly
/// triggers. A Deployment without an enabled directory refuses before any
/// request. Every signed-in member may search, as every member may browse.
pub(super) async fn public_directory_search(
    context: &CommandContext<'_>,
    _account: &Account,
    query: String,
) -> Result<Outcome, ApiError> {
    let deployment = context.deployment_plugins().await?;
    let Some(kind) = deployment.plugins.public_directory_kind else {
        return Err(ApiError::forbidden(
            "this Deployment does not enable a public MCP directory",
        ));
    };
    let query = query.trim();
    if query.chars().count() < crate::public_directory::MIN_QUERY_CHARS {
        return Err(ApiError::invalid_argument(format!(
            "a public directory search needs a query of at least {} characters",
            crate::public_directory::MIN_QUERY_CHARS
        )));
    }
    let base = deployment
        .plugins
        .public_directory_url
        .as_deref()
        .unwrap_or_default();
    let entries =
        crate::public_directory::search(kind, base, query, &context.config().policy.security)
            .await
            .map_err(directory_search_error)?;
    let mut view = DirectorySearchView {
        query: query.to_owned(),
        entries: entries
            .into_iter()
            .map(|entry| DirectoryEntryView {
                name: entry.name,
                version: entry.version,
                description: entry.description,
                homepage: entry.homepage,
                mcp_url: entry.mcp_url,
                headers: entry.headers,
                auth_required: entry.auth_required,
                first_party: entry.first_party,
                official: entry.official,
            })
            .collect(),
        truncated: false,
    };
    let mut result = serde_json::to_value(&view).map_err(json_error)?;
    loop {
        let size = serde_json::to_string(&result)
            .map_err(|_| ApiError::internal("the directory search view is not serializable"))?
            .len();
        if size <= MAX_PACKAGE_VIEW_BYTES || view.entries.is_empty() {
            break;
        }
        view.truncated = true;
        view.entries.pop();
        result = serde_json::to_value(&view).map_err(json_error)?;
    }

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The files one skill keeps in the File store before its event names them.
struct StoredSkillFiles {
    /// The scripts, by name and digest.
    scripts: Vec<SkillScript>,
    /// The reference documents, by path and digest.
    references: Vec<SkillFile>,
    /// The assets, by path and digest.
    assets: Vec<SkillFile>,
}

/// Writes one server's transport configuration into an event payload.
fn put_server_configuration(server: &crate::plugins::PackageServer, data: &mut Value) {
    let crate::plugins::PackageTransport::Http { url, headers } = &server.transport;
    data["url"] = json!(url);
    data["headers"] = json!(headers);
}

/// Whether an update may reuse an existing server's identity.
///
/// A different HTTP URL is a different server: its credential and Approval
/// Rules must not follow the new destination. A historical stdio server is
/// never the same server as a package's Streamable HTTP server.
fn server_matches(
    old: &neha_record::state::McpServerView,
    new: &crate::plugins::PackageServer,
) -> bool {
    let crate::plugins::PackageTransport::Http { url, .. } = &new.transport;
    old.name == new.name
        && old.transport() == McpTransport::StreamableHttp
        && old
            .url
            .as_deref()
            .is_some_and(|old_url| canonical_mcp_url(old_url) == canonical_mcp_url(url))
}

/// The complete payload of a skill addition or update.
fn skill_event_data(
    skill: &crate::plugins::PackageSkill,
    id: Id,
    plugin: Id,
    stored: &StoredSkillFiles,
) -> Value {
    let mut data = json!({
        "skill": id,
        "library": SkillLibrary::Space,
        "bot": null,
        "name": skill.name,
        "description": skill.description,
        "body": skill.body,
        "scripts": stored.scripts,
        "plugin": plugin,
    });
    if !stored.references.is_empty() {
        data["references"] = json!(stored.references);
    }
    if !stored.assets.is_empty() {
        data["assets"] = json!(stored.assets);
    }
    data
}

/// Test-only pauses between a package's rule snapshot and its append.
#[cfg(feature = "test-support")]
pub(crate) mod rule_cleanup_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    type Pause = (Arc<Notify>, Arc<Notify>);
    static PAUSES: Mutex<Option<HashMap<Id, Pause>>> = Mutex::new(None);

    /// Installs a pause before one package command appends its rule cleanup.
    #[allow(dead_code)]
    pub(crate) fn pause_for_test(command: Id) -> Pause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        PAUSES
            .lock()
            .expect("plugin rule cleanup pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(command, pause.clone());
        pause
    }

    /// Waits while the command holds its library and approvals locks.
    pub(super) async fn before_append(command: Id) {
        let pause = PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

/// Test-only pauses before package removal takes its role lock.
#[cfg(feature = "test-support")]
pub(crate) mod remove_role_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    type Pause = (Arc<Notify>, Arc<Notify>);
    static PAUSES: Mutex<Option<HashMap<Id, Pause>>> = Mutex::new(None);

    /// Installs a pause before one removal's role check.
    #[allow(dead_code)]
    pub(crate) fn pause_for_test(command: Id) -> Pause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        PAUSES
            .lock()
            .expect("plugin removal role pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(command, pause.clone());
        pause
    }

    /// Waits before the command acquires `roles`.
    pub(crate) async fn before_roles(command: Id) {
        let pause = PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

/// Installs a package from a source the Admin allowed.
///
/// The source is read before any lock is taken and before the install decides
/// anything, so a stalled archive body does not hold the Space's libraries; the
/// package's bytes then take the install path [`install_read`] takes for every
/// source. A recorded answer replays first, so a retry claims what the record
/// holds and costs the source no request.
/// Installs a package whose bytes were already read and shown.
///
/// The digest is a precondition: a directory source can change between the
/// read that showed it and this command, and the bytes the Space records must
/// be the bytes the caller showed.
pub(super) async fn plugin_install(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    source: String,
    expected_digest: String,
) -> Result<Outcome, ApiError> {
    install_from_source(
        context,
        account,
        command_id,
        fingerprint,
        source,
        Some(expected_digest),
    )
    .await
}

/// Installs a package from an allowed source without a pinned digest.
///
/// Only unit tests call this: the command surface requires `plugin_install_pinned`
/// so a package the Admin saw is the package the Space records.
#[cfg(test)]
pub(super) async fn unpinned_plugin_install_for_test(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    source: String,
    expected_digest: Option<String>,
) -> Result<Outcome, ApiError> {
    install_from_source(
        context,
        account,
        command_id,
        fingerprint,
        source,
        expected_digest,
    )
    .await
}

/// Installs a package from an allowed source, pinning its digest when stated.
async fn install_from_source(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    source: String,
    expected_digest: Option<String>,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin installs a package"));
    }
    if let Some(outcome) = replay_install(context, account, command_id, &fingerprint).await? {
        require_still_administers(context, account, "only the Admin installs a package")?;
        return Ok(outcome);
    }
    let read = read_package(context, &source).await;
    require_still_administers(context, account, "only the Admin installs a package")?;
    let read = read?;

    install_read(
        context,
        account,
        command_id,
        fingerprint,
        read,
        expected_digest,
        None,
    )
    .await
}

/// Installs one package an index names.
///
/// The package is fetched from the index and checked against its digest, then
/// it takes the same install path a source's package takes. A recorded answer
/// replays first, so a retry costs the index no request.
#[allow(clippy::too_many_arguments)]
pub(super) async fn plugin_install_index(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    index: String,
    name: String,
    expected_digest: String,
    expected_source: String,
    expected_installed_digest: Option<String>,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin installs a package"));
    }
    if let Some(outcome) = replay_install(context, account, command_id, &fingerprint).await? {
        require_still_administers(context, account, "only the Admin installs a package")?;
        return Ok(outcome);
    }
    let read = read_index_package(
        context,
        &index,
        &name,
        Some(PackagePin {
            digest: &expected_digest,
            source: &expected_source,
        }),
    )
    .await;
    require_still_administers(context, account, "only the Admin installs a package")?;
    let read = read?;

    install_read(
        context,
        account,
        command_id,
        fingerprint,
        read,
        None,
        expected_installed_digest,
    )
    .await
}

/// Answers a retried install before it reads a package.
///
/// The bytes the answer names are not recreated: a package's source bytes are
/// not on the record, so the replay answers what was recorded and claims nothing.
async fn replay_install(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
) -> Result<Option<Outcome>, ApiError> {
    replay_owned(context.store(), command_id, fingerprint, account).await
}

/// Installs one package that was already read.
///
/// Reading a package is the whole install: no code from it runs. Every check
/// that can refuse the install happens before anything is written, so a
/// refusal leaves the record as it was. The read happened outside every lock,
/// so these checks are the first thing the install does.
///
/// The lock is taken once the package is here, for the checks against what the
/// Space holds, the File store writes, and the append. The deterministic archive
/// is stored under `plugins/<digest>.tar.gz` before any event names it. A failed
/// append leaves an unreferenced object, which the File store never deletes; a
/// retry reuses it.
///
/// Installing a package under a name the Space holds updates it in place. A
/// server with the same name and transport and a skill with the same name keep
/// their identities; only components the new version leaves behind are
/// removed. A server or skill the new package would collide with otherwise is
/// reported in `skipped`, not refused.
pub(super) async fn install_read(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    read: ReadPackage,
    expected_digest: Option<String>,
    expected_installed_digest: Option<String>,
) -> Result<Outcome, ApiError> {
    let prepared = prepare_install(read, expected_digest.as_deref())?;

    // Role changes take their own lock; holding it from the check through the
    // append makes the role that admitted the command the role that writes it.
    // The global order is `roles` -> `library` -> `approvals`, matching member
    // disposal and Bot deletion; no holder of `approvals` takes the other two.
    // The plan, the File store writes, and the append below all run under
    // these three locks; none of them takes a lock of its own.
    let _roles = context.locks().roles().await;
    require_still_administers(context, account, "only the Admin installs a package")?;
    // The install adds to the Space's library, so it takes the same lock a
    // skill add or remove takes: its checks and its append are one decision. A
    // retry of this same command may have finished while this one read, so ask
    // again under the lock.
    let _library = context.locks().library().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // Rule additions, removals, and approval answers serialize on `approvals`.
    // Keep that lock through the rule snapshot and append so a package update
    // cannot delete a rule twice or miss one added while it was deciding.
    // `approvals` is innermost: its holders never acquire `library` or `roles`.
    let _decisions = context.locks().approvals().await;

    let planned = plan_package_install(
        context,
        account,
        &prepared,
        expected_installed_digest.as_deref(),
    )
    .await?;
    #[cfg(feature = "test-support")]
    rule_cleanup_pause::before_append(command_id).await;

    let appended = append_with_secrets(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        planned.drafts,
        Some(planned.result.clone()),
        planned.secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }
    context.mcp_tools().invalidate();

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: planned.result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// What one package install records, planned under the caller's `library` and
/// `approvals` locks.
struct PlannedInstall {
    /// The MCP servers the install created or kept.
    servers: Vec<Id>,
    /// The skills the install created or kept in the Space's library.
    skills: Vec<Id>,
    /// The servers' names and sign-in facts, in creation order.
    server_views: Vec<InstalledServer>,
    /// The skills' names and script facts, in creation order.
    skill_views: Vec<InstalledSkill>,
    /// Components the install left out, one reported line each.
    skipped: Vec<String>,
    /// The install's event drafts in record order.
    drafts: Vec<EventDraft>,
    /// The credentials that leave atomically with servers the install removes.
    secret_writes: Vec<SecretWrite>,
    /// The answer the interactive install command records.
    result: Value,
}

/// Plans and publishes one prepared package without appending anything.
///
/// The caller holds `roles`, `library`, and `approvals` in the global lock
/// order, so the plan, the File store writes, and the rule snapshot all see
/// one state. The returned drafts, credential removals, and answer are the
/// exact events the interactive install appends; an import folds the same
/// drafts into its own atomic append and writes no separate receipt.
/// Refuses any new or URL-changed HTTP MCP server in a package whose host is
/// not permitted by `[mcp] allowed_domains` / `NEHA_ALLOWED_MCP_DOMAINS`.
/// Existing servers whose canonical URL is unchanged stay exempt only on an
/// in-place same-source update (`align_components == true`), matching
/// `component_events`.
fn check_package_allowed_mcp_domains(
    allowed_domains: &[String],
    servers: &[crate::plugins::PackageServer],
    old_servers: &[neha_record::state::McpServerView],
    align_components: bool,
) -> Result<(), ApiError> {
    if allowed_domains.is_empty() {
        return Ok(());
    }
    for server in servers {
        if align_components && old_servers.iter().any(|old| server_matches(old, server)) {
            continue;
        }
        let crate::plugins::PackageTransport::Http { url, .. } = &server.transport;
        super::mcp::check_mcp_allowed_domain(allowed_domains, url)?;
    }
    Ok(())
}

async fn plan_package_install(
    context: &CommandContext<'_>,
    account: &Account,
    prepared: &PreparedInstall,
    expected_installed_digest: Option<&str>,
) -> Result<PlannedInstall, ApiError> {
    let deployment = context.deployment_plugins().await?;
    let plan = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        plan_install(&state, prepared, expected_installed_digest)?
    };
    check_package_allowed_mcp_domains(
        &deployment.allowed_mcp_domains,
        &plan.servers,
        &plan.old_servers,
        plan.align_components,
    )?;
    finish_package_install(context, account, prepared, &plan).await
}

/// Publishes one already-planned package install and prepares its events.
///
/// The caller holds `roles`, `library`, and `approvals` in the global lock
/// order and has decided the plan may publish: no byte is written before that
/// decision, so a guarded sync can refuse a destructive change with nothing
/// stored. The returned drafts, credential removals, and answer are the exact
/// events the interactive install appends.
async fn finish_package_install(
    context: &CommandContext<'_>,
    account: &Account,
    prepared: &PreparedInstall,
    plan: &InstallPlan,
) -> Result<PlannedInstall, ApiError> {
    let published = publish_package(context, prepared, plan).await?;
    let mcp_outgoing_drafts_declared = !prepared.package.mcp_outgoing_drafts.is_empty()
        || prepared.package.mcp_outgoing_drafts_forced;
    let components = component_events(plan, &published, account.id, mcp_outgoing_drafts_declared)?;
    let secret_writes = components
        .removed_server_ids
        .iter()
        .map(|server| {
            context
                .secrets()
                .delete_mcp_server_write(*server)
                .map_err(|_| ApiError::internal("cannot remove the MCP credential"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let rule_drafts = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        rule_removals(&state, &components, account.id)
    };
    let servers = components.server_ids.clone();
    let skills = components.skill_ids.clone();
    let server_views = plan
        .servers
        .iter()
        .zip(&components.server_ids)
        .map(|(server, id)| {
            let crate::plugins::PackageTransport::Http { url, .. } = &server.transport;
            InstalledServer {
                id: *id,
                auth_required: server.auth_required,
                url: Some(url.clone()),
            }
        })
        .collect();
    let skill_views = plan
        .skills
        .iter()
        .zip(&components.skill_ids)
        .map(|(skill, id)| InstalledSkill {
            id: *id,
            name: skill.name.clone(),
            has_scripts: !skill.scripts.is_empty(),
        })
        .collect();
    let skipped = plan.skipped.clone();
    let (drafts, result) = install_record(prepared, plan, &components, rule_drafts, account.id)?;

    Ok(PlannedInstall {
        servers,
        skills,
        server_views,
        skill_views,
        skipped,
        drafts,
        secret_writes,
        result,
    })
}

/// One built-in official package read and checked for a standard install.
///
/// Reading runs before the import takes its locks, exactly as an interactive
/// install reads before locking; the package comes from the enabled built-in
/// official directory and never from the network.
pub(super) struct OfficialInstall {
    /// The package, read and checked against this Neha version.
    prepared: PreparedInstall,
}

/// Reads and validates one built-in official package the import may install.
///
/// The package name must be one the built-in official directory offers and
/// the caller must still administer the Space. A package that already passed
/// these checks is installed under the import's locks by [`install_official`].
pub(super) async fn read_official_install(
    context: &CommandContext<'_>,
    account: &Account,
    name: &str,
) -> Result<OfficialInstall, ApiError> {
    require_still_administers(context, account, "only the Admin installs a package")?;
    let read = read_index_package(context, crate::builtin_plugins::OFFICIAL, name, None).await?;
    require_still_administers(context, account, "only the Admin installs a package")?;
    let prepared = prepare_install(read, None)?;
    Ok(OfficialInstall { prepared })
}

/// What one standard official install contributes to its caller's append.
pub(super) struct InstalledOfficial {
    /// The MCP servers the install created or kept.
    pub(super) servers: Vec<Id>,
    /// The skills the install created or kept in the Space's library.
    pub(super) skills: Vec<Id>,
    /// The servers' names and sign-in facts, in creation order.
    pub(super) server_views: Vec<InstalledServer>,
    /// The skills' names and script facts, in creation order.
    pub(super) skill_views: Vec<InstalledSkill>,
    /// Components the install left out, one reported line each.
    pub(super) skipped: Vec<String>,
    /// The install's event drafts, in record order: rule removals, the
    /// package event, component events, and any skipped report.
    pub(super) drafts: Vec<EventDraft>,
    /// The credentials that leave atomically with removed servers.
    pub(super) secret_writes: Vec<SecretWrite>,
}

/// Plans and publishes one read official package under the caller's locks.
///
/// The caller holds `roles`, `library`, and `approvals` (and may hold
/// `computer_assignments` after them) and appends the returned drafts in its
/// own atomic command: nothing here appends, records a receipt, or invalidates
/// the MCP tool cache. A caller that became a non-Admin while waiting is
/// refused before any byte is written.
pub(super) async fn install_official(
    context: &CommandContext<'_>,
    account: &Account,
    install: &OfficialInstall,
) -> Result<InstalledOfficial, ApiError> {
    require_still_administers(context, account, "only the Admin installs a package")?;
    let planned = plan_package_install(context, account, &install.prepared, None).await?;
    Ok(InstalledOfficial {
        servers: planned.servers,
        skills: planned.skills,
        server_views: planned.server_views,
        skill_views: planned.skill_views,
        skipped: planned.skipped,
        drafts: planned.drafts,
        secret_writes: planned.secret_writes,
    })
}

/// Whether an automatic built-in sync leaves every existing component in place.
///
/// The sync updates an installed copy in place. Moving an MCP server to a
/// different endpoint or dropping one would clear its Vault credential,
/// Approval rules, and Bot bindings, so any such change waits for an Admin to
/// confirm it through Update.
fn is_non_destructive_builtin_sync(plan: &InstallPlan) -> bool {
    plan.align_components
        && plan
            .old_servers
            .iter()
            .all(|old| plan.servers.iter().any(|new| server_matches(old, new)))
        && plan
            .old_skills
            .iter()
            .all(|old| plan.skills.iter().any(|new| old.name == new.name))
}

/// Returns the installed built-in official packages whose content is stale.
fn stale_builtin_packages(state: &neha_record::state::State) -> Vec<&'static str> {
    state
        .plugins
        .iter()
        .filter(|plugin| {
            plugin.source_identity.as_deref() == Some(crate::builtin_plugins::OFFICIAL)
        })
        .filter_map(|plugin| {
            let package = crate::builtin_plugins::find(&plugin.name)?;
            let digest = builtin_digest(package.name)?;
            builtin_update_needed(
                digest,
                Some(crate::builtin_plugins::VERSION),
                &plugin.digest,
                plugin.version.as_deref(),
            )
            .then_some(package.name)
        })
        .collect()
}

/// Returns the deterministic Space Admin an automatic built-in sync acts for.
///
/// The Owner is preferred; otherwise the eligible Admin with the smallest
/// identifier. The update is recorded as that Admin's command, so the record
/// keeps one accountable author instead of inventing a System author.
fn space_admin(state: &neha_record::state::State) -> Option<Account> {
    let chosen = state
        .users
        .values()
        .filter(|user| user.role.owns())
        .min_by_key(|user| user.id)
        .or_else(|| {
            state
                .users
                .values()
                .filter(|user| user.role.administers())
                .min_by_key(|user| user.id)
        })?;

    Some(Account {
        id: chosen.id,
        display_name: chosen.display_name.clone(),
        is_admin: chosen.role.administers(),
        role: chosen.role,
    })
}

/// Logs one built-in synchronization failure without failing the Space open.
fn warn_builtin_sync_failed(name: &str, error: impl std::fmt::Display) {
    tracing::warn!(
        target: "neha::space",
        event = "plugins.builtin_sync.failed",
        plugin = name,
        error = %error,
        "an installed built-in plugin did not synchronize"
    );
}

/// Synchronizes installed built-in official packages with this Neha release.
///
/// Runs when a Space opens, before the push cursor and Run recovery, so a Bot
/// immediately sees this build's embedded Skill bodies. An installed built-in
/// package whose content digest changed syncs silently when every existing MCP
/// server keeps its name and endpoint and every existing Skill keeps its name;
/// enablement, Bot bindings, Vault credentials, and Approval rules stay
/// intact. A destructive change, a newer installed version, a Deployment
/// policy that hides the package, or a failure leaves the record as it is and
/// logs a structured warning, so the Space still opens and an Admin can apply
/// the update manually. With nothing stale the call does no I/O.
pub(crate) async fn sync_builtin_plugins(context: &CommandContext<'_>) {
    let candidates = match context.state().read() {
        Ok(state) => stale_builtin_packages(&state),
        Err(_) => {
            tracing::warn!(
                target: "neha::space",
                event = "plugins.builtin_sync.state_unreadable",
                "installed built-in plugins were not synchronized"
            );
            return;
        }
    };
    if candidates.is_empty() {
        return;
    }
    let deployment = match context.deployment_plugins().await {
        Ok(deployment) => deployment,
        Err(_) => {
            tracing::warn!(
                target: "neha::space",
                event = "plugins.builtin_sync.policy_unreadable",
                "installed built-in plugins were not synchronized"
            );
            return;
        }
    };
    if !deployment.plugins.builtin_index {
        return;
    }
    for name in candidates {
        if deployment
            .plugins
            .hidden_builtins
            .iter()
            .any(|hidden| hidden == name)
        {
            continue;
        }
        sync_builtin_plugin(context, name, &deployment.allowed_mcp_domains).await;
    }
}

/// Synchronizes one installed built-in official package.
///
/// A failure is this package's own: it is logged and never blocks the Space
/// from opening or the other packages from syncing.
async fn sync_builtin_plugin(
    context: &CommandContext<'_>,
    name: &'static str,
    allowed_mcp_domains: &[String],
) {
    let prepared = match read_builtin_package(name).and_then(|read| prepare_install(read, None)) {
        Ok(prepared) => prepared,
        Err(error) => {
            warn_builtin_sync_failed(name, error);
            return;
        }
    };
    let Some(account) = context
        .state()
        .read()
        .ok()
        .and_then(|state| space_admin(&state))
    else {
        return;
    };

    // The global order is `roles` -> `library` -> `approvals`, matching an
    // interactive install; the plan, the File store writes, and the append run
    // under all three so the sync sees one library state.
    let _roles = context.locks().roles().await;
    let _library = context.locks().library().await;
    let _approvals = context.locks().approvals().await;

    let (plugin, installed_digest) = {
        let Ok(state) = context.state().read() else {
            warn_builtin_sync_failed(name, "state lock");
            return;
        };
        let still_admin = state
            .users
            .get(&account.id)
            .is_some_and(|user| user.role.administers());
        if !still_admin {
            return;
        }
        let Some(current) = state.plugins.iter().find(|plugin| {
            plugin.name == name
                && plugin.source_identity.as_deref() == Some(crate::builtin_plugins::OFFICIAL)
        }) else {
            return;
        };
        let Some(digest) = builtin_digest(name) else {
            return;
        };
        if !builtin_update_needed(
            digest,
            Some(crate::builtin_plugins::VERSION),
            &current.digest,
            current.version.as_deref(),
        ) {
            return;
        }
        (current.plugin, current.digest.clone())
    };
    let mut command_id = Id::from_deterministic(
        0,
        &[
            &b"builtin-plugin-sync"[..],
            plugin.as_uuid().as_bytes(),
            prepared.digest.as_bytes(),
        ],
    );
    let fingerprint = format!("builtin-plugin-sync:{plugin}:{}", prepared.digest);
    // The deterministic id names one (plugin, target digest) transition. A
    // development or canary build that moves content back and forth can find
    // an older transition's recorded answer while the installed copy still
    // differs from the target; that answer is not this sync's result, so
    // record the new transition under a fresh id. The under-lock recheck
    // above already proved the installed content is not the target.
    match replay_owned(context.store(), command_id, &fingerprint, &account).await {
        Ok(None) => {}
        Ok(Some(_)) | Err(_) => command_id = Id::new(),
    }
    let plan = {
        let Ok(state) = context.state().read() else {
            warn_builtin_sync_failed(name, "state lock");
            return;
        };
        match plan_install(&state, &prepared, Some(&installed_digest)) {
            Ok(plan) => plan,
            Err(error) => {
                warn_builtin_sync_failed(name, error);
                return;
            }
        }
    };
    if !is_non_destructive_builtin_sync(&plan) {
        tracing::warn!(
            target: "neha::space",
            event = "plugins.builtin_sync.skipped_destructive",
            plugin = name,
            "an installed built-in plugin changed its MCP servers or removed components; it waits for an Admin to update it"
        );
        return;
    }
    if let Err(error) = check_package_allowed_mcp_domains(
        allowed_mcp_domains,
        &plan.servers,
        &plan.old_servers,
        plan.align_components,
    ) {
        warn_builtin_sync_failed(name, error);
        return;
    }
    let planned = match finish_package_install(context, &account, &prepared, &plan).await {
        Ok(planned) => planned,
        Err(error) => {
            warn_builtin_sync_failed(name, error);
            return;
        }
    };
    let appended = match append_with_secrets(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        planned.drafts,
        Some(planned.result.clone()),
        planned.secret_writes,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            warn_builtin_sync_failed(name, error);
            return;
        }
    };
    if appended.existing {
        return;
    }
    context.mcp_tools().invalidate();
    tracing::info!(
        target: "neha::space",
        event = "plugins.builtin_sync.updated",
        plugin = name,
        version = crate::builtin_plugins::VERSION,
        digest = %prepared.digest,
        "an installed built-in plugin synchronized with this Neha release"
    );
}

/// One MCP server an official install created or kept.
#[derive(Clone, Debug)]
pub(super) struct InstalledServer {
    /// The server the record names.
    pub(super) id: Id,
    /// Whether the package declared that its tools need a sign-in.
    pub(super) auth_required: bool,
    /// The server's endpoint.
    pub(super) url: Option<String>,
}

/// One Skill an official install created or kept.
#[derive(Clone, Debug)]
pub(super) struct InstalledSkill {
    /// The Skill the record names.
    pub(super) id: Id,
    /// The name the Space registers it under.
    pub(super) name: String,
    /// Whether the Skill carries an executable script.
    pub(super) has_scripts: bool,
}

/// A package read that passed every check a lock is not needed for, with the
/// archive the install stores.
struct PreparedInstall {
    source: String,
    source_identity: String,
    commit: Option<String>,
    package: Package,
    digest: String,
    version: Option<String>,
    skipped: Vec<String>,
    name: String,
    archive: Vec<u8>,
}

/// Checks the read package against what the caller showed and what this Space
/// runs, and encodes the archive the install stores.
///
/// These are the checks that refuse before anything is written: a digest that
/// differs from the one the caller reviewed, or a package outside the Neha
/// versions it supports.
fn prepare_install(
    read: ReadPackage,
    expected_digest: Option<&str>,
) -> Result<PreparedInstall, ApiError> {
    // A caller that read the package first names the digest it showed, and a
    // directory source can change between the two reads. Refuse instead of
    // installing and recording bytes that are not the ones the caller showed.
    if let Some(expected) = expected_digest
        && expected != read.digest
    {
        return Err(ApiError::invalid_argument(
            "the package changed since it was read; review it again before installing",
        ));
    }
    // A package outside the Neha versions it supports would be recorded and
    // then never work; refuse it before anything is written and say what it
    // needs.
    if !read.compatible() {
        let range = read
            .package
            .engines
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        return Err(ApiError::invalid_argument(format!(
            "the package supports Neha {range}, and this Space runs {}",
            neha_version()
        )));
    }
    let ReadPackage {
        source,
        source_identity,
        commit,
        files,
        package,
        digest,
        version,
        skipped,
    } = read;
    let name = package.manifest.name.clone();
    let archive = encode_stored_archive(&files).map_err(plugin_error)?;
    drop(files);
    Ok(PreparedInstall {
        source,
        source_identity,
        commit,
        package,
        digest,
        version,
        skipped,
        name,
        archive,
    })
}

/// What installing the package does to the Space's library, read under the
/// install's locks.
struct InstallPlan {
    /// The plugin the record names: the replaced package's, or a new one.
    plugin: Id,
    /// Whether the new package comes from the source the installed one did.
    align_components: bool,
    /// The package the Space holds under this name, when it holds one.
    replaced: Option<neha_record::state::PluginView>,
    servers: Vec<crate::plugins::PackageServer>,
    skills: Vec<crate::plugins::PackageSkill>,
    /// Collisions the install leaves alone, bounded for the record.
    skipped: Vec<String>,
    old_servers: Vec<neha_record::state::McpServerView>,
    old_skills: Vec<neha_record::state::SkillView>,
}

/// Plans the install against the library as the projection holds it now.
///
/// The preview showed this same plan against the state it read; the install
/// applies it again now that it holds the locks, and records what it did. An
/// update is refused when the installed package changed since the caller
/// reviewed it, or when an external source offers an older version than the
/// one installed. A built-in official package updates on changed content as
/// long as the installed version is not newer than this Neha release.
fn plan_install(
    state: &State,
    prepared: &PreparedInstall,
    expected_installed_digest: Option<&str>,
) -> Result<InstallPlan, ApiError> {
    let replaced = state
        .plugins
        .iter()
        .find(|view| view.name == prepared.name)
        .cloned();
    // Even without a caller-supplied precondition, never move an installed
    // built-in copy to an older Neha release: a rolling cluster or an old
    // CLI must not undo the content a newer release already synced.
    if prepared.source_identity == crate::builtin_plugins::OFFICIAL
        && let Some(current) = replaced.as_ref()
        && current.source_identity.as_deref() == Some(crate::builtin_plugins::OFFICIAL)
        && crate::package_index::newer_version(
            current.version.as_deref(),
            prepared.version.as_deref(),
        )
    {
        return Err(ApiError::invalid_argument(
            "the package offers an older version; remove it first or install a newer one",
        ));
    }
    if let Some(expected) = expected_installed_digest {
        let current = replaced.as_ref().filter(|old| {
            old.digest == expected
                && old.source_identity.as_deref() == Some(prepared.source_identity.as_str())
        });
        let Some(current) = current else {
            return Err(ApiError::invalid_argument(
                "the installed package changed; review the update again",
            ));
        };
        if prepared.source_identity == crate::builtin_plugins::OFFICIAL {
            if prepared.digest == current.digest {
                return Err(ApiError::invalid_argument(
                    "the installed package is already up to date",
                ));
            }
            // A built-in package stamps the Neha release version: an older
            // binary never replaces a copy a newer release already synced.
            if crate::package_index::newer_version(
                current.version.as_deref(),
                prepared.version.as_deref(),
            ) {
                return Err(ApiError::invalid_argument(
                    "the package offers an older version; remove it first or install a newer one",
                ));
            }
        } else if !crate::package_index::newer_version(
            prepared.version.as_deref(),
            current.version.as_deref(),
        ) {
            return Err(ApiError::invalid_argument(
                "the package offers an older version; remove it first or install a newer one",
            ));
        }
    }
    let old_servers = replaced.as_ref().map_or_else(Vec::new, |old| {
        old.servers
            .iter()
            .filter_map(|server| state.mcp(*server).cloned())
            .collect::<Vec<_>>()
    });
    let old_skills = replaced.as_ref().map_or_else(Vec::new, |old| {
        old.skills
            .iter()
            .filter_map(|skill| state.skill(*skill).cloned())
            .collect::<Vec<_>>()
    });
    let PackagePlan {
        servers,
        skills,
        skipped,
    } = plan_package(
        state,
        &prepared.package,
        replaced.as_ref(),
        prepared.skipped.clone(),
    )?;
    let plugin = replaced.as_ref().map_or_else(Id::new, |old| old.plugin);
    let align_components = replaced.as_ref().is_some_and(|old| {
        old.source_identity.as_deref() == Some(prepared.source_identity.as_str())
    });
    Ok(InstallPlan {
        plugin,
        align_components,
        replaced,
        servers,
        skills,
        skipped: bound_skipped(skipped),
        old_servers,
        old_skills,
    })
}

/// The package's bytes as the File store holds them, written before the
/// record names any of them.
struct PublishedPackage {
    /// Every skill's files, by digest; the record keeps only path and digest.
    stored: Vec<StoredSkillFiles>,
}

/// Writes the package's bytes: the archive, then every skill file.
///
/// The installed archive is durable before the record can name it; the
/// content digest is the package file map's identity, so this named write
/// deliberately does not use the content-addressed File `put` path.
async fn publish_package(
    context: &CommandContext<'_>,
    prepared: &PreparedInstall,
    plan: &InstallPlan,
) -> Result<PublishedPackage, ApiError> {
    context
        .blobs()
        .put_plugin_archive(&prepared.digest, &prepared.archive)
        .await?;
    let mut stored: Vec<StoredSkillFiles> = Vec::with_capacity(plan.skills.len());
    for skill in &plan.skills {
        let mut scripts = Vec::with_capacity(skill.scripts.len());
        for script in &skill.scripts {
            let sha256 = context.blobs().put_slice(script.content.as_bytes()).await?;
            scripts.push(SkillScript {
                name: script.name.clone(),
                sha256,
                external_read: script.external_read,
                always_ask: script.always_ask,
                read_only: script.read_only,
                outgoing_draft: script.outgoing_draft.clone(),
            });
        }
        let mut references = Vec::with_capacity(skill.references.len());
        for reference in &skill.references {
            references.push(SkillFile {
                name: reference.name.clone(),
                sha256: context.blobs().put_slice(&reference.content).await?,
            });
        }
        let mut assets = Vec::with_capacity(skill.assets.len());
        for asset in &skill.assets {
            assets.push(SkillFile {
                name: asset.name.clone(),
                sha256: context.blobs().put_slice(&asset.content).await?,
            });
        }
        stored.push(StoredSkillFiles {
            scripts,
            references,
            assets,
        });
    }
    Ok(PublishedPackage { stored })
}

/// The server and skill events an install writes, and the components it
/// removes.
struct ComponentEvents {
    server_ids: Vec<Id>,
    skill_ids: Vec<Id>,
    drafts: Vec<EventDraft>,
    /// The active servers replaced by this upgrade whose credentials leave atomically.
    removed_server_ids: Vec<Id>,
    /// The replaced package's servers the new package leaves behind.
    removed_server_rule_ids: Vec<Id>,
    /// The replaced package's skills the new package leaves behind.
    removed_skill_rule_ids: Vec<Id>,
}

/// Writes the server and skill events: removals first, then the additions and
/// updates, for servers then skills.
///
/// Servers align only within the same source and at the same destination: a
/// match keeps the identity that Vault credentials, Bot bindings, and Approval
/// Rules name; a different URL or launch configuration does not. Skills from
/// the same source align by name; their ids are the ones Bot bindings and
/// script Approval Rules keep, so a match replaces only the document and
/// files.
fn component_events(
    plan: &InstallPlan,
    published: &PublishedPackage,
    account: Id,
    mcp_outgoing_drafts_declared: bool,
) -> Result<ComponentEvents, ApiError> {
    let InstallPlan {
        plugin,
        align_components,
        replaced,
        servers,
        skills,
        old_servers,
        old_skills,
        ..
    } = plan;
    let mut server_ids = Vec::with_capacity(servers.len());
    let mut server_drafts = Vec::with_capacity(servers.len());
    let mut matched_servers = HashSet::new();
    for server in servers {
        let existing = old_servers.iter().find(|old| {
            *align_components
                && !matched_servers.contains(&old.server)
                && server_matches(old, server)
        });
        let id = existing.map_or_else(Id::new, |old| old.server);
        server_ids.push(id);
        if existing.is_some() {
            matched_servers.insert(id);
            let mut data = json!({
                "server": id,
                "credential": false,
                "by": account,
                "scope": McpScope::Space,
            });
            put_server_configuration(server, &mut data);
            let mut draft =
                EventDraft::new(EventKind::McpServerUpdated, Author::User(account), data);
            if mcp_outgoing_drafts_declared {
                draft = draft.at_version(2);
            }
            server_drafts.push(draft);
        } else {
            let mut data = json!({
                "server": id,
                "name": server.name,
                "scope": McpScope::Space,
                "user": null,
                "by": account,
                "plugin": plugin,
            });
            put_server_configuration(server, &mut data);
            let mut draft = EventDraft::new(EventKind::McpServerAdded, Author::User(account), data);
            if mcp_outgoing_drafts_declared {
                draft = draft.at_version(2);
            }
            server_drafts.push(draft);
        }
        // A package may declare a lazy-auth server: the handshake and tool
        // list succeed anonymously, but every tool call needs a bearer. The
        // declaration rides its own Presentation event so an older reader
        // keeps the server and replays the addition unchanged.
        let was_required = existing.is_some_and(|old| old.auth_required);
        if server.auth_required != was_required {
            server_drafts.push(EventDraft::new(
                EventKind::McpServerAuthRequired,
                Author::User(account),
                json!({
                    "server": id,
                    "auth_required": server.auth_required,
                    "scope": McpScope::Space,
                }),
            ));
        }
    }
    let removed_server_ids: Vec<Id> = old_servers
        .iter()
        .filter(|old| !matched_servers.contains(&old.server))
        .map(|old| old.server)
        .collect();
    let removed_server_rule_ids: Vec<Id> = replaced.as_ref().map_or_else(Vec::new, |old| {
        old.servers
            .iter()
            .copied()
            .filter(|server| !matched_servers.contains(server))
            .collect()
    });
    let mut drafts = Vec::with_capacity(removed_server_ids.len() + server_drafts.len());
    for server in &removed_server_ids {
        drafts.push(EventDraft::new(
            EventKind::McpServerRemoved,
            Author::User(account),
            json!({"server": server, "scope": McpScope::Space}),
        ));
    }
    drafts.extend(server_drafts);

    let mut skill_ids = Vec::with_capacity(skills.len());
    let mut skill_drafts = Vec::with_capacity(skills.len());
    let mut matched_skills = HashSet::new();
    for (skill, files) in skills.iter().zip(&published.stored) {
        let existing = old_skills.iter().find(|old| {
            *align_components && !matched_skills.contains(&old.id) && old.name == skill.name
        });
        let id = existing.map_or_else(Id::new, |old| old.id);
        skill_ids.push(id);
        let mut scripts = files.scripts.clone();
        if let Some(old) = existing {
            neha::record::preserve_script_safety_metadata(&old.scripts, &mut scripts);
            neha_record::state::skills::apply_script_safety_history(
                &old.script_safety_history,
                &mut scripts,
            );
            let next_history_len = neha_record::state::skills::script_safety_history_len_after(
                &old.script_safety_history,
                &old.scripts,
                &scripts,
            );
            if next_history_len > neha_record::state::skills::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
                && next_history_len > old.script_safety_history.len()
            {
                return Err(ApiError::invalid_argument(format!(
                    "skill '{}' exceeds the maximum of {} protected script safety history entries",
                    skill.name,
                    neha_record::state::skills::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
                )));
            }
        } else {
            let empty_history = std::collections::BTreeMap::new();
            let next_history_len = neha_record::state::skills::script_safety_history_len_after(
                &empty_history,
                &[],
                &scripts,
            );
            if next_history_len > neha_record::state::skills::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES {
                return Err(ApiError::invalid_argument(format!(
                    "skill '{}' exceeds the maximum of {} protected script safety history entries",
                    skill.name,
                    neha_record::state::skills::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
                )));
            }
        }
        let safety_metadata = scripts.iter().any(|script| {
            script.external_read
                || script.always_ask
                || script.read_only
                || script.outgoing_draft.is_some()
        });
        let mut data = skill_event_data(skill, id, *plugin, files);
        data["scripts"] = json!(scripts);
        if existing.is_some() {
            matched_skills.insert(id);
            let mut draft = EventDraft::new(EventKind::SkillUpdated, Author::User(account), data);
            if safety_metadata {
                draft = draft.at_version(3);
            }
            skill_drafts.push(draft);
        } else {
            let mut draft = EventDraft::new(EventKind::SkillAdded, Author::User(account), data);
            if safety_metadata {
                draft = draft.at_version(3);
            } else if !files.references.is_empty() || !files.assets.is_empty() {
                draft = draft.at_version(2);
            }
            skill_drafts.push(draft);
        }
    }
    let removed_skill_ids: Vec<Id> = old_skills
        .iter()
        .filter(|old| !matched_skills.contains(&old.id))
        .map(|old| old.id)
        .collect();
    let removed_skill_rule_ids: Vec<Id> = replaced.as_ref().map_or_else(Vec::new, |old| {
        old.skills
            .iter()
            .copied()
            .filter(|skill| !matched_skills.contains(skill))
            .collect()
    });
    for skill in &removed_skill_ids {
        drafts.push(EventDraft::new(
            EventKind::SkillRemoved,
            Author::User(account),
            json!({"skill": skill, "library": SkillLibrary::Space}),
        ));
    }
    drafts.extend(skill_drafts);

    Ok(ComponentEvents {
        server_ids,
        skill_ids,
        drafts,
        removed_server_ids,
        removed_server_rule_ids,
        removed_skill_rule_ids,
    })
}

/// The rules that name a component the install removes, as removals.
///
/// A removed component can leave rules that name its id; remove those rules in
/// the same append. Rules for matched components stay untouched.
fn rule_removals(state: &State, events: &ComponentEvents, account: Id) -> Vec<EventDraft> {
    state
        .rules
        .iter()
        .filter(|rule| {
            rule.server
                .is_some_and(|server| events.removed_server_rule_ids.contains(&server))
                || rule
                    .skill
                    .is_some_and(|skill| events.removed_skill_rule_ids.contains(&skill))
        })
        .map(|rule| {
            EventDraft::new(
                EventKind::RuleRemoved,
                Author::User(account),
                json!({"rule": rule.rule, "bot": rule.bot, "user": account}),
            )
            .acting(account)
        })
        .collect()
}

/// The record of the install: the rule removals, the package event, the
/// component events, and the report when something was skipped, with the
/// answer the command returns.
fn install_record(
    prepared: &PreparedInstall,
    plan: &InstallPlan,
    events: &ComponentEvents,
    rule_drafts: Vec<EventDraft>,
    account: Id,
) -> Result<(Vec<EventDraft>, Value), ApiError> {
    let mcp_outgoing_drafts_declared = !prepared.package.mcp_outgoing_drafts.is_empty()
        || prepared.package.mcp_outgoing_drafts_forced;
    let result = serde_json::to_value(PluginInstallResult {
        plugin: plan.plugin,
        name: prepared.name.clone(),
        version: prepared.version.clone(),
        digest: prepared.digest.clone(),
        commit: prepared.commit.clone(),
        source: prepared.source.clone(),
        servers: plan
            .servers
            .iter()
            .zip(&events.server_ids)
            .map(|(server, id)| {
                let crate::plugins::PackageTransport::Http { url, .. } = &server.transport;
                PluginInstallServer {
                    server: *id,
                    name: server.name.clone(),
                    url: Some(url.clone()),
                    command: None,
                    transport: Some(McpTransport::StreamableHttp),
                }
            })
            .collect::<Vec<_>>(),
        skills: plan
            .skills
            .iter()
            .zip(&events.skill_ids)
            .map(|(skill, id)| PluginInstallSkill {
                skill: *id,
                name: skill.name.clone(),
            })
            .collect::<Vec<_>>(),
        skipped: plan.skipped.clone(),
        cleanup: None,
        user: account,
    })
    .map_err(json_error)?;
    let mut drafts = Vec::with_capacity(2 + rule_drafts.len() + events.drafts.len());
    drafts.extend(rule_drafts);
    let mut data = json!({
        "plugin": plan.plugin,
        "name": prepared.name,
        "version": prepared.version,
        "digest": prepared.digest,
        "commit": prepared.commit,
        "source": prepared.source,
        "source_identity": prepared.source_identity,
        "servers": events.server_ids,
        "skills": events.skill_ids,
    });
    if !prepared.package.mcp_outgoing_drafts.is_empty() {
        data["mcp_outgoing_drafts"] = json!(prepared.package.mcp_outgoing_drafts);
    }
    if prepared.package.mcp_outgoing_drafts_forced {
        data["mcp_outgoing_drafts_forced"] = json!(true);
    }
    let mut plugin_draft = EventDraft::new(
        if plan.replaced.is_some() {
            EventKind::PluginUpdated
        } else {
            EventKind::PluginInstalled
        },
        Author::User(account),
        data,
    );
    if mcp_outgoing_drafts_declared {
        plugin_draft = plugin_draft.at_version(2);
    }
    drafts.push(plugin_draft);
    drafts.extend(events.drafts.iter().cloned());
    if !plan.skipped.is_empty()
        || plan
            .replaced
            .as_ref()
            .is_some_and(|old| !old.skipped.is_empty())
    {
        drafts.push(EventDraft::new(
            EventKind::PluginReported,
            Author::User(account),
            json!({"plugin": plan.plugin, "skipped": plan.skipped}),
        ));
    }
    Ok((drafts, result))
}

/// Lists the built-in official directory and configured package indexes.
///
/// Every configured index is read concurrently, and an index that cannot be
/// read is reported in its own view instead of hiding the others. A package the
/// Space already holds is marked installed. Browsing reads only: no index entry
/// and no package is recorded, so every Member may browse.
pub(super) async fn plugin_browse(
    context: &CommandContext<'_>,
    _account: &Account,
    refresh: bool,
) -> Result<Outcome, ApiError> {
    let deployment = context.deployment_plugins().await?;
    let plugins = &deployment.plugins;
    let installed: Vec<InstalledPlugin> = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .plugins
            .iter()
            .map(|view| InstalledPlugin {
                name: view.name.clone(),
                version: view.version.clone(),
                digest: view.digest.clone(),
                source: view.source.clone(),
                source_identity: view.source_identity.clone(),
            })
            .collect()
    };
    let mut view = crate::package_index::browse(
        &plugins.indexes,
        &plugins.trusted_indexes,
        context.plugin_indexes(),
        &installed,
        plugins.builtin_index,
        &plugins.hidden_builtins,
        refresh,
        context.config().policy.security.clone(),
    )
    .await;
    // The page learns the Deployment's directory and custom-URL policy from the
    // same snapshot the indexes came from, so the search control and the manual
    // URL form show only what this Space may actually do.
    view.public_directory_kind = plugins
        .public_directory_kind
        .map(|kind| kind.as_str().to_owned());
    view.allow_custom_mcp_urls = plugins.allow_custom_mcp_urls;
    // A browse answer rides one command frame like a package page. Drop a
    // quarter of the entries per pass rather than one at a time, and say that
    // the page is partial instead of hiding what it left out.
    let mut result = serde_json::to_value(&view).map_err(json_error)?;
    loop {
        let size = serde_json::to_string(&result)
            .map_err(|_| ApiError::internal("the browse view is not serializable"))?
            .len();
        if size <= MAX_PACKAGE_VIEW_BYTES || view.packages.is_empty() {
            break;
        }
        view.truncated = true;
        let keep = view.packages.len() * 3 / 4;
        view.packages.truncate(keep);
        result = serde_json::to_value(&view).map_err(json_error)?;
    }

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Lists the packages the Space installed and what each brought.
///
/// Each row carries the package's icon as a data URL when its stored archive
/// declares a readable one, so the client shows an installed package the same
/// way it shows one in the directory. The icon is display data: an archive that
/// cannot be read or validated, or an icon past the package asset bound, leaves
/// that row without an icon instead of failing the list.
pub(super) async fn plugin_list(
    context: &CommandContext<'_>,
    _account: &Account,
) -> Result<Outcome, ApiError> {
    // Read the projection first and not across an await: the File store is
    // read outside the state lock, so a slow store does not hold the Space's
    // libraries.
    let mut rows: Vec<(String, Value)> = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut packages = Vec::with_capacity(state.plugins.len());
        for plugin in &state.plugins {
            // A name comes from the view the id names: an id the projection
            // no longer holds is left out.
            let servers: Vec<Value> = plugin
                .servers
                .iter()
                .filter_map(|server| {
                    state.mcp(*server).map(|view| {
                        json!({
                            "server": view.server,
                            "name": view.name,
                        })
                    })
                })
                .collect();
            let skills: Vec<Value> = plugin
                .skills
                .iter()
                .filter_map(|skill| {
                    state.skill(*skill).map(|view| {
                        json!({
                            "skill": view.id,
                            "name": view.name,
                        })
                    })
                })
                .collect();
            packages.push((
                plugin.digest.clone(),
                json!({
                    "plugin": plugin.plugin,
                    "name": plugin.name,
                    "version": plugin.version,
                    "digest": plugin.digest,
                    "commit": plugin.commit,
                    "source": plugin.source,
                    "source_identity": plugin.source_identity,
                    "enabled": plugin.enabled,
                    "servers": servers,
                    "skills": skills,
                    "icon": null,
                }),
            ));
        }
        packages
    };
    // An icon is display data, and the list can name many packages: read at most
    // a fixed number of archives and retain at most a fixed number of icon
    // bytes. The frame trim below still drops icons from the end when the
    // answer would outgrow the frame.
    let mut icon_bytes = 0_usize;
    for (digest, row) in rows.iter_mut().take(MAX_LIST_ICON_ARCHIVES) {
        if icon_bytes >= MAX_LIST_ICON_BYTES {
            break;
        }
        let Some((icon, bytes)) = installed_plugin_icon(context.blobs(), digest).await else {
            continue;
        };
        if icon_bytes.saturating_add(bytes) > MAX_LIST_ICON_BYTES {
            break;
        }
        icon_bytes += bytes;
        row["icon"] = json!(icon);
    }
    // The answer rides one command frame like a package page. Drop icons from
    // the end until it fits: the facts of every package stay, and an icon is
    // the least essential part of a row.
    let mut packages: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    loop {
        let size = serde_json::to_string(&packages)
            .map_err(|_| ApiError::internal("the package list is not serializable"))?
            .len();
        if size <= MAX_PACKAGE_VIEW_BYTES {
            break;
        }
        let Some(position) = packages
            .iter()
            .rposition(|row| row.get("icon").is_some_and(|icon| !icon.is_null()))
        else {
            break;
        };
        packages[position]["icon"] = Value::Null;
    }

    Ok(Outcome {
        committed: None,
        result: Value::Array(packages),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Returns one installed package's icon as the data URL a row carries and the
/// icon's byte length, the budget one list counts.
///
/// The archive is read back from the File store and checked against the digest
/// the record pins, through the same reader a package page uses. An archive
/// that is missing, corrupt, or holds an unreadable icon answers `None`.
async fn installed_plugin_icon(blobs: &Blobs, digest: &str) -> Option<(String, usize)> {
    let files = read_installed_archive(blobs, digest).await.ok()?;
    let package = validate(&files).ok()?;
    let icon = package_asset_data_url(package.icon.as_ref(), &files)?;
    let bytes = files.get(&package.icon.as_ref()?.path)?.len();
    Some((icon, bytes))
}

/// Removes one package and everything it brought.
///
/// The record keeps the events that installed it and what it brought; what
/// leaves the Space is the credentials and the package's bytes outside it.
/// Those are not the record's, so a replay of this command re-attempts their
/// cleanup before it answers: a Space that stopped between the append and the
/// cleanup leaves nothing behind once the command is retried.
///
/// A cleanup that does not finish is not an error: the record already changed,
/// so the answer is the command's and carries the cleanup it still owes. A
/// replay finishes it. The shipped CLI sends a new command id for a retry, so a
/// removal the record already holds is also finished by a new command that
/// names the package; that path writes no event. A directory a later command
/// reinstalled under the same name and digest is the active package and stays.
pub(super) async fn plugin_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    plugin: Id,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin removes a package"));
    }
    #[cfg(feature = "test-support")]
    remove_role_pause::before_roles(command_id).await;
    // Role changes take their own lock; holding it from the check through the
    // append makes the role that admitted the command the role that writes it.
    // The global order is `roles` -> `library` -> `approvals`, matching member
    // disposal and Bot deletion; no holder of `approvals` takes the other two.
    let _roles = context.locks().roles().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        require_still_administers(context, account, "only the Admin removes a package")?;
        return Ok(outcome);
    }
    // A removal takes skills away, so it takes the same lock a skill change
    // takes: its read and its append are one decision.
    let _library = context.locks().library().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        require_still_administers(context, account, "only the Admin removes a package")?;
        return Ok(outcome);
    }
    require_still_administers(context, account, "only the Admin removes a package")?;
    // Package removal deletes rules in the same append. Serialize with rule
    // changes using the same `library` -> `approvals` order as Bot deletion.
    let _decisions = context.locks().approvals().await;
    let view = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .cloned()
    };
    let Some(view) = view else {
        return Err(ApiError::not_found("no such package"));
    };
    let secret_writes = view
        .servers
        .iter()
        .map(|server| {
            context
                .secrets()
                .delete_mcp_server_write(*server)
                .map_err(|_| ApiError::internal("cannot remove the MCP credential"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let result = serde_json::to_value(PluginRemoveResult {
        plugin,
        name: view.name.clone(),
        cleanup: None,
        user: account.id,
    })
    .map_err(json_error)?;
    let rule_drafts = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .rules
            .iter()
            .filter(|rule| {
                rule.server
                    .is_some_and(|server| view.servers.contains(&server))
                    || rule.skill.is_some_and(|skill| view.skills.contains(&skill))
            })
            .map(|rule| {
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(account.id),
                    json!({"rule": rule.rule, "bot": rule.bot, "user": account.id}),
                )
                .acting(account.id)
            })
            .collect::<Vec<_>>()
    };
    #[cfg(feature = "test-support")]
    rule_cleanup_pause::before_append(command_id).await;
    let mut drafts = Vec::with_capacity(1 + rule_drafts.len());
    drafts.extend(rule_drafts);
    drafts.push(EventDraft::new(
        EventKind::PluginRemoved,
        Author::User(account.id),
        json!({"plugin": plugin}),
    ));
    let appended = append_with_secrets(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }
    context.mcp_tools().invalidate();

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Offers a package's servers and skills, or stops offering them.
///
/// The package stays installed either way: a disabled package's servers and
/// skills stay in the record, and no run is offered them.
pub(super) async fn plugin_set_enabled(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    plugin: Id,
    enabled: bool,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin offers a package"));
    }
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // What a package offers changes with this switch, so its read and its
    // append are one decision under the same lock a library change takes.
    let _library = context.locks().library().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such package"))?
    };
    let result = serde_json::to_value(PluginEnabledResult {
        plugin,
        enabled,
        user: account.id,
    })
    .map_err(json_error)?;
    if view.enabled == enabled {
        // The package already stands as asked; the answer is recorded so a
        // retry cannot turn into a second change.
        context
            .store()
            .record_command_result(command_id, &fingerprint, account.id, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.store(), command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let kind = if enabled {
        EventKind::PluginEnabled
    } else {
        EventKind::PluginDisabled
    };
    let draft = EventDraft::new(kind, Author::User(account.id), json!({"plugin": plugin}));
    let appended = append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    context.mcp_tools().invalidate();
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

#[cfg(test)]
mod tests;
