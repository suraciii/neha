//! The Plugin commands: installing, previewing, browsing, listing, enabling,
//! and removing packages, and finishing the cleanup a removal owes.
//!
//! A package is read and validated before anything is recorded; the record
//! names its bytes by digest, and what a removal cleans lies outside the
//! record. Each handler validates the caller and returns what the client
//! should see; a command that is already recorded answers from its store.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, MAX_PLUGIN_SOURCE_BYTES, McpScope, McpTransport, SkillFile,
    SkillLibrary, SkillScript,
};
use neha::seq::Seq;
use serde_json::{Value, json};

use crate::identity::Account;
use crate::mcp::{HeaderClass, header_class};
use crate::package_index::InstalledPackage;
use crate::plugins::{
    Package, PackageAsset, PackageServerView, PackageSkillView, PackageView, Source,
    directory_source_identity, extract_archive, fetch_archive, index_source_identity, neha_version,
    parse_source, read_authorized_directory, read_installed_package, repository_source_identity,
    validate,
};
use crate::server::ApiError;
use crate::state::State;

use super::mcp::recorded_working_directory;
use super::{
    CLEANUP_FINISHED, CommandContext, Outcome, append, cleanup_warning, json_error, read,
    recorded_outcome, replay_owned, require_still_administers, still_administers, store_error,
    warned_replay, with_cleanup,
};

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
pub(super) fn view_outcome(view: PackageView) -> Result<Outcome, ApiError> {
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
        servers: Vec<PackageServerView>,
        skills: Vec<PackageSkillView>,
        skipped: Vec<String>,
    ) -> PackageView {
        PackageView {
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
    let mut skipped = Vec::new();
    let files = match &parsed {
        // A directory source is authorized and read as one decision: the bytes
        // that are read are the bytes the allow list decided about.
        Source::Directory { path } => {
            read_authorized_directory(path, &context.plugins.sources, &mut skipped)
                .map_err(plugin_error)?
        }
        Source::Repository { .. } => {
            // What the Space may install from is the loader's one decision, and
            // it is checked before anything is fetched: a refused source costs
            // no request.
            crate::plugins::authorize_source(&parsed, &context.plugins.sources)
                .map_err(plugin_error)?;
            let bytes = fetch_archive(&parsed, &context.plugins.sources)
                .await
                .map_err(plugin_error)?;
            extract_archive(&bytes, &mut skipped).map_err(plugin_error)?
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
        Source::Repository { url, .. } => repository_source_identity(url),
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
    let builtin = index == crate::builtin_plugins::OFFICIAL;
    if builtin {
        if !context.plugins.builtin_index {
            return Err(ApiError::invalid_argument(
                "the index is not one an Admin allows",
            ));
        }
    } else if !context
        .plugins
        .indexes
        .iter()
        .any(|allowed| allowed == index)
    {
        return Err(ApiError::invalid_argument(
            "the index is not one an Admin allows",
        ));
    }
    if !crate::package_index::valid_package_name(name) {
        return Err(ApiError::invalid_argument(
            "a package name is 1 to 64 printable bytes",
        ));
    }
    if builtin {
        let Some(builtin) = crate::builtin_plugins::find(name) else {
            return Err(ApiError::not_found("the index offers no such package"));
        };
        // A built-in package has one source identity: the directory URI. An
        // archive URL cannot pin it, even when its content digest is right.
        if let Some(pin) = pin
            && pin.source != crate::builtin_plugins::OFFICIAL
        {
            return Err(ApiError::invalid_argument(
                "the package's source changed since it was previewed; review it again before installing",
            ));
        }
        let files = crate::builtin_plugins::files(builtin);
        let package = validate(&files).map_err(plugin_error)?;
        if package.manifest.name != name {
            return Err(ApiError::invalid_argument(format!(
                "the index lists a package named `{name}`, and its archive names `{}`",
                package.manifest.name
            )));
        }
        let digest = crate::plugins::digest(&files);
        if let Some(pin) = pin
            && pin.digest != digest
        {
            return Err(ApiError::invalid_argument(
                "the package changed since it was previewed; review it again before installing",
            ));
        }
        let mut skipped = Vec::new();
        skipped.extend(package.skipped.clone());
        let version = record_version(package.manifest.version.as_deref(), &mut skipped);

        return Ok(ReadPackage {
            source: crate::builtin_plugins::OFFICIAL.to_owned(),
            source_identity: crate::builtin_plugins::OFFICIAL.to_owned(),
            commit: None,
            files,
            package,
            digest,
            version,
            skipped,
        });
    }
    // The same read a browse would show, from the cache when it is fresh: an
    // index that answered a moment ago is the index an install reads.
    let (document, _) = context
        .plugin_indexes
        .document(index, false)
        .await
        .map_err(ApiError::invalid_argument)?;
    let Some(entry) = document
        .packages
        .iter()
        .find(|package| package.name == name)
    else {
        return Err(ApiError::not_found("the index offers no such package"));
    };
    let archive = crate::package_index::resolve_archive(index, &entry.archive)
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
    let bytes = crate::package_index::fetch_index_archive(&archive, &entry.sha256)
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

/// States the servers one plan keeps, as a package view lists them.
fn declared_servers(servers: &[crate::plugins::PackageServer]) -> Vec<PackageServerView> {
    servers
        .iter()
        .map(|server| {
            let mut row = PackageServerView {
                server: None,
                name: server.name.clone(),
                transport: "streamable-http".to_owned(),
                url: None,
                command: None,
            };
            match &server.transport {
                crate::plugins::PackageTransport::Http { url, .. } => {
                    row.url = Some(url.clone());
                }
                crate::plugins::PackageTransport::Stdio(stdio) => {
                    row.transport = "stdio".to_owned();
                    row.command = Some(stdio.command.clone());
                }
            }
            row
        })
        .collect()
}

/// States the skills one plan keeps, as a package view lists them.
fn declared_skills(skills: &[crate::plugins::PackageSkill]) -> Vec<PackageSkillView> {
    skills
        .iter()
        .map(|skill| PackageSkillView {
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
/// address the record refuses, a stdio server this machine cannot sandbox, a
/// working directory that leaves its root, and the Space's server limit. A
/// preview shows the plan, and an install applies it again under the library
/// lock, so both answer the same question against the state they read.
fn plan_package(
    state: &State,
    package: &Package,
    replaced: Option<&crate::state::PluginView>,
    published_root: &Path,
    published_data: &Path,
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
        match &mut server.transport {
            crate::plugins::PackageTransport::Http { url, headers } => {
                // A header that could carry a credential keeps the whole server
                // out of the record: the loader checks a header's shape, and
                // the command decides which names the Space sends. The report
                // names the header and never its value.
                if let Some(header) = headers.keys().find_map(|name| {
                    matches!(header_class(name), Some(HeaderClass::Credential))
                        .then(|| name.clone())
                }) {
                    skipped.push(format!(
                        "mcp.json: the server `{}` is skipped because it configures the `{header}` \
                         header, which could carry a credential",
                        server.key
                    ));
                    continue;
                }
                // The package schema admits addresses the record refuses, and a
                // server the record cannot hold must not fail the whole package.
                if !neha::record::McpServerAdded::valid_url(url) {
                    skipped.push(format!(
                        "mcp.json: the server `{}` names an address this Space cannot call: \
                         {url}",
                        server.key
                    ));
                    continue;
                }
                // A header the client owns is dropped with a report: the record
                // holds visible data, and the client supplies this one itself.
                let generated: Vec<String> = headers
                    .keys()
                    .filter(|name| matches!(header_class(name), Some(HeaderClass::Generated)))
                    .cloned()
                    .collect();
                for header in generated {
                    headers.remove(&header);
                    skipped.push(format!(
                        "mcp.json: the server `{}` drops the `{header}` header it configures, \
                         because the Space sets that header itself",
                        server.key
                    ));
                }
            }
            crate::plugins::PackageTransport::Stdio(stdio) => {
                if crate::hosting::is_multi_space() {
                    skipped.push(format!(
                        "mcp.json: the server `{}` is skipped because hosted Spaces allow only \
                         remote HTTP MCP servers",
                        server.key
                    ));
                    continue;
                }
                // The contract skips a stdio server a machine cannot sandbox
                // rather than registering one that can never run. The install
                // asks the smoke check, not the cheap one: a machine with
                // bubblewrap installed can still refuse to start a sandboxed
                // process. The same checks run at launch time as defense in
                // depth.
                if !crate::stdio::sandbox_smoke() {
                    skipped.push(format!(
                        "mcp.json: the server `{}` is skipped because this Space cannot sandbox \
                         a stdio server",
                        server.key
                    ));
                    continue;
                }
                // The loader keeps the working directory's symbolic
                // expression; only these final roots say what a `..` or a
                // second placeholder removes. Resolve the expression with the
                // launch's own helper and skip only the server whose directory
                // leaves the root it names.
                if recorded_working_directory(stdio, published_root, published_data).is_err() {
                    skipped.push(format!(
                        "mcp.json: the server `{}` is skipped because its `cwd` leaves the \
                         directory it is rooted at",
                        server.key
                    ));
                    continue;
                }
                // The loader reads a launch configuration into the form the
                // record keeps; the record is the last gate, and a server it
                // cannot hold is skipped with a report like any other.
                if let Err(reason) = stdio.validate() {
                    skipped.push(format!(
                        "mcp.json: the server `{}` has a launch configuration this Space cannot \
                         hold: {reason}",
                        server.key
                    ));
                    continue;
                }
            }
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
    if state.mcps.len().saturating_sub(freed) + servers.len() > crate::state::MAX_MCP_SERVERS {
        return Err(ApiError::invalid_argument(format!(
            "a Space connects at most {} MCP servers; this package cannot be installed now",
            crate::state::MAX_MCP_SERVERS
        )));
    }

    Ok(PackagePlan {
        servers,
        skills,
        skipped,
    })
}

/// Reads one installed package and what it brought.
pub(super) fn plugin_detail(
    context: &CommandContext<'_>,
    account: &Account,
    plugin: Id,
) -> Result<Outcome, ApiError> {
    let (recorded, servers, skills) = {
        let state = context
            .state
            .lock()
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
                let mut row = PackageServerView {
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
            .map(|skill| PackageSkillView {
                skill: Some(skill.id),
                name: skill.name.clone(),
                description: clip_bytes(&skill.description, MAX_VIEW_SKILL_DESCRIPTION_BYTES),
            })
            .collect();
        (recorded, servers, skills)
    };

    // The record names the directory the install published, so the page reads
    // the bytes that were pinned, not whatever a source holds now.
    let root = context
        .home
        .plugins_dir()
        .join(format!("{}@{}", recorded.name, recorded.digest));
    if !root.is_dir() {
        return Err(ApiError::not_found(
            "the installed copy of the package is missing; install it again",
        ));
    }
    // A directory walk reports what it skips; a copy the install published has
    // no such entry, and the digest decides whether the copy is the one the
    // record pins, so the report is not the page's.
    let files = read_installed_package(&root, &mut Vec::new()).map_err(plugin_error)?;
    // The record pins the bytes, so the page checks the digest before it reads
    // anything else out of them.
    let digest = crate::plugins::digest(&files);
    if digest != recorded.digest {
        return Err(ApiError::internal(
            "the installed copy of the package does not match its recorded digest",
        ));
    }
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
    preview_read(context, read?)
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
        preview_read(context, read)
    } else {
        preview_declared(read)
    }
}

/// Answers a preview of one package that was already read.
///
/// The plan is the one an install would apply: it is made against the state the
/// preview reads, and the install plans again against the state it writes to.
fn preview_read(context: &CommandContext<'_>, read: ReadPackage) -> Result<Outcome, ApiError> {
    let name = read.package.manifest.name.clone();
    let published_root = context
        .home
        .plugins_dir()
        .join(format!("{name}@{}", read.digest));
    let published_data = context.home.plugin_data_dir(&name);
    let plan = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let replaced = state.plugins.iter().find(|view| view.name == name);
        plan_package(
            &state,
            &read.package,
            replaced,
            &published_root,
            &published_data,
            read.skipped.clone(),
        )?
    };
    let view = read.view(
        None,
        None,
        declared_servers(&plan.servers),
        declared_skills(&plan.skills),
        bound_skipped(plan.skipped),
    );

    view_outcome(view)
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
    match &server.transport {
        crate::plugins::PackageTransport::Http { url, headers } => {
            data["url"] = json!(url);
            data["headers"] = json!(headers);
        }
        crate::plugins::PackageTransport::Stdio(stdio) => {
            // The placeholders stay in the record: a launch expands them
            // against the roots it resolves at that moment.
            data["command"] = json!(stdio.command);
            data["args"] = json!(stdio.args);
            data["env"] = json!(stdio.env);
            if let Some(cwd) = &stdio.cwd {
                data["cwd"] = json!(cwd);
            }
            if stdio.data_cwd {
                data["data_cwd"] = json!(true);
            }
        }
    }
}

/// The transport a package server declares.
fn server_transport(server: &crate::plugins::PackageServer) -> McpTransport {
    match server.transport {
        crate::plugins::PackageTransport::Http { .. } => McpTransport::StreamableHttp,
        crate::plugins::PackageTransport::Stdio(_) => McpTransport::Stdio,
    }
}

/// Whether an update may reuse an existing server's identity.
///
/// A different HTTP URL or stdio launch configuration is a different server:
/// its credential and Approval Rules must not follow the new destination.
fn server_matches(old: &crate::state::McpServerView, new: &crate::plugins::PackageServer) -> bool {
    if old.name != new.name || old.transport() != server_transport(new) {
        return false;
    }
    match &new.transport {
        crate::plugins::PackageTransport::Http { url, .. } => old.url.as_deref() == Some(url),
        crate::plugins::PackageTransport::Stdio(stdio) => {
            old.command.as_deref() == Some(stdio.command.as_str())
                && old.args == stdio.args
                && old.env == stdio.env
                && old.cwd == stdio.cwd
                && old.data_cwd == stdio.data_cwd
        }
    }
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
pub(super) async fn plugin_install(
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

/// Answers a retried install before it reads a package, and finishes the
/// cleanup a stopped copy left behind.
///
/// A recorded answer is final, but the work it describes may have stopped
/// before it cleaned up after itself; a retry finishes that. The bytes the
/// answer names are not recreated: a package's source bytes are not on the
/// record, so the replay answers what was recorded and claims nothing. The
/// staging directory belongs to the command, so it is removed either way.
async fn replay_install(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: &str,
) -> Result<Option<Outcome>, ApiError> {
    let Some(outcome) = replay_owned(context.store, command_id, fingerprint, account).await? else {
        return Ok(None);
    };
    let staging = staging_dir(&context.home.plugins_dir(), command_id);
    let _library = context.library.lock().await;
    discard_staging(&staging);
    let failures = finish_recorded_cleanup(context, command_id).await;

    Ok(Some(warned_replay(outcome, &failures)))
}

/// Whether two parseable package versions are not strictly newer.
///
/// A missing or unparseable version keeps the existing replace behavior; only
/// two SemVer values where the offered one has no newer precedence are refused.
fn is_version_not_newer(old: Option<&str>, new: Option<&str>) -> bool {
    match (
        old.and_then(|version| semver::Version::parse(version).ok()),
        new.and_then(|version| semver::Version::parse(version).ok()),
    ) {
        (Some(_), Some(_)) => !crate::package_index::newer_version(new, old),
        _ => false,
    }
}

/// Installs one package that was already read.
///
/// Reading a package is the whole install: no code from it runs. Every check
/// that can refuse the install happens before anything is written, so a
/// refusal leaves the record as it was. The read happened outside every lock,
/// so these checks are the first thing the install does.
///
/// The lock is taken once the package is here, for the checks against what the
/// Space holds, the staged write, the publish, and the append.
///
/// The package is written under a staging directory unique to this command,
/// `<home>/plugins/.staging-<command>`, and published as
/// `<home>/plugins/<name>@<digest>` before its events enter the record: a
/// command that answers success names bytes that are on disk. Publishing never
/// writes into a directory the Space already serves, so a concurrent install of
/// the same digest keeps the one that is there. A directory a failed append
/// published is removed again only when it was not there before and no record
/// names it; an orphan directory is harmless, and a retry is idempotent. The
/// staging directory is removed on every failure and before a recorded answer
/// is replayed.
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
    // A caller that read the package first names the digest it showed, and a
    // directory source can change between the two reads. Refuse instead of
    // installing and recording bytes that are not the ones the caller showed.
    if let Some(expected) = &expected_digest
        && expected != &read.digest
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
    let plugins = context.home.plugins_dir();
    let staging = staging_dir(&plugins, command_id);
    let name = package.manifest.name.clone();
    // A package's own stdio command names a file the install publishes, and
    // extraction keeps every file as data: the writer marks those files
    // executable so the launch can start one. Computed from the package as
    // read, so the published bytes do not depend on which servers this Space
    // decides to register.
    let executables = package_executable_paths(&package.servers);

    // Role changes take their own lock; holding it from the check through the
    // append makes the role that admitted the command the role that writes it.
    // The global order is `roles` -> `library` -> `approvals`, matching member
    // disposal and Bot deletion; no holder of `approvals` takes the other two.
    let _roles = context.roles.lock().await;
    require_still_administers(context, account, "only the Admin installs a package")?;
    // The install adds to the Space's library, so it takes the same lock a
    // skill add or remove takes: its checks and its append are one decision. A
    // retry of this same command may have finished while this one read, so ask
    // again under the lock.
    let _library = context.library.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        discard_staging(&staging);
        let failures = finish_recorded_cleanup(context, command_id).await;
        return Ok(warned_replay(outcome, &failures));
    }
    // Rule additions, removals, and approval answers serialize on `approvals`.
    // Keep that lock through the rule snapshot and append so a package update
    // cannot delete a rule twice or miss one added while it was deciding.
    // `approvals` is innermost: its holders never acquire `library` or `roles`.
    let _decisions = context.approvals.lock().await;

    // The loader keeps a stdio working directory symbolic because the roots it
    // would expand are not known until this install publishes the package. Here
    // they are: the digest names the directory the install writes and the
    // package name names its data directory, so the containment the loader
    // cannot decide is decided against these final roots. Both are the paths
    // `stdio_locations` resolves for a launch, so one rule governs both.
    let published_root = context.home.plugins_dir().join(format!("{name}@{digest}"));
    let published_data = context.home.plugin_data_dir(&name);
    // The preview shows this same plan against the state it read; the install
    // applies it again now that it holds the lock, and records what it did.
    let (replaced, old_servers, old_skills, plan) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let replaced = state.plugins.iter().find(|view| view.name == name).cloned();
        if let Some(expected) = expected_installed_digest.as_deref() {
            let current = replaced.as_ref().filter(|old| {
                old.digest == expected
                    && old.source_identity.as_deref() == Some(source_identity.as_str())
            });
            let Some(current) = current else {
                return Err(ApiError::invalid_argument(
                    "the installed package changed; review the update again",
                ));
            };
            if is_version_not_newer(current.version.as_deref(), version.as_deref()) {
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
        let plan = plan_package(
            &state,
            &package,
            replaced.as_ref(),
            &published_root,
            &published_data,
            skipped,
        )?;
        (replaced, old_servers, old_skills, plan)
    };
    let PackagePlan {
        servers,
        skills,
        skipped,
    } = plan;
    let skipped = bound_skipped(skipped);

    let plugin = replaced.as_ref().map_or_else(Id::new, |old| old.plugin);
    let align_components = replaced
        .as_ref()
        .is_some_and(|old| old.source_identity.as_deref() == Some(source_identity.as_str()));
    // A stdio server keeps its installed dependencies and its state in the
    // plugin's data directory, which must exist before the first launch and
    // outlives every update. A package that brings no stdio server needs none:
    // installing it leaves no directory behind.
    if servers.iter().any(|server| {
        matches!(
            &server.transport,
            crate::plugins::PackageTransport::Stdio(_)
        )
    }) {
        std::fs::create_dir_all(context.home.plugin_data_dir(&name))
            .map_err(|_| ApiError::internal("cannot create the package's data directory"))?;
    }
    // Every skill file goes to the File store before the record names it; the
    // record keeps only its path and digest.
    let mut stored: Vec<StoredSkillFiles> = Vec::with_capacity(skills.len());
    for skill in &skills {
        let mut scripts = Vec::with_capacity(skill.scripts.len());
        for script in &skill.scripts {
            let sha256 = context.blobs.put(script.content.as_bytes()).await?;
            scripts.push(SkillScript {
                name: script.name.clone(),
                sha256,
            });
        }
        let mut references = Vec::with_capacity(skill.references.len());
        for reference in &skill.references {
            references.push(SkillFile {
                name: reference.name.clone(),
                sha256: context.blobs.put(&reference.content).await?,
            });
        }
        let mut assets = Vec::with_capacity(skill.assets.len());
        for asset in &skill.assets {
            assets.push(SkillFile {
                name: asset.name.clone(),
                sha256: context.blobs.put(&asset.content).await?,
            });
        }
        stored.push(StoredSkillFiles {
            scripts,
            references,
            assets,
        });
    }

    // Align servers only within the same source and at the same destination.
    // A match keeps the identity that Vault credentials, Bot bindings, and
    // Approval Rules name; a different URL or launch configuration does not.
    let mut server_ids = Vec::with_capacity(servers.len());
    let mut server_drafts = Vec::with_capacity(servers.len());
    let mut matched_servers = HashSet::new();
    for server in &servers {
        let existing = old_servers.iter().find(|old| {
            align_components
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
                "by": account.id,
                "scope": McpScope::Space,
            });
            put_server_configuration(server, &mut data);
            server_drafts.push(EventDraft::new(
                EventKind::McpServerUpdated,
                Author::User(account.id),
                data,
            ));
        } else {
            let mut data = json!({
                "server": id,
                "name": server.name,
                "scope": McpScope::Space,
                "user": null,
                "by": account.id,
                "plugin": plugin,
            });
            put_server_configuration(server, &mut data);
            server_drafts.push(EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(account.id),
                data,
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
    let mut server_removals = Vec::with_capacity(removed_server_ids.len());
    for server in &removed_server_ids {
        server_removals.push(EventDraft::new(
            EventKind::McpServerRemoved,
            Author::User(account.id),
            json!({"server": server, "scope": McpScope::Space}),
        ));
    }
    let mut ordered = Vec::with_capacity(server_removals.len() + server_drafts.len());
    ordered.extend(server_removals);
    ordered.extend(server_drafts);
    let server_drafts = ordered;

    // Skills from the same source align by name. Their ids are the ones Bot
    // bindings and script Approval Rules keep, so a match replaces only the
    // document and files.
    let mut skill_ids = Vec::with_capacity(skills.len());
    let mut skill_drafts = Vec::with_capacity(skills.len());
    let mut matched_skills = HashSet::new();
    for (skill, files) in skills.iter().zip(&stored) {
        let existing = old_skills.iter().find(|old| {
            align_components && !matched_skills.contains(&old.id) && old.name == skill.name
        });
        let id = existing.map_or_else(Id::new, |old| old.id);
        skill_ids.push(id);
        if existing.is_some() {
            matched_skills.insert(id);
            skill_drafts.push(EventDraft::new(
                EventKind::SkillUpdated,
                Author::User(account.id),
                skill_event_data(skill, id, plugin, files),
            ));
        } else {
            let mut draft = EventDraft::new(
                EventKind::SkillAdded,
                Author::User(account.id),
                skill_event_data(skill, id, plugin, files),
            );
            if !files.references.is_empty() || !files.assets.is_empty() {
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
    let mut skill_removals = Vec::with_capacity(removed_skill_ids.len());
    for skill in &removed_skill_ids {
        skill_removals.push(EventDraft::new(
            EventKind::SkillRemoved,
            Author::User(account.id),
            json!({"skill": skill, "library": SkillLibrary::Space}),
        ));
    }
    let mut ordered = Vec::with_capacity(skill_removals.len() + skill_drafts.len());
    ordered.extend(skill_removals);
    ordered.extend(skill_drafts);
    let skill_drafts = ordered;

    // A removed component can leave rules that name its id. Remove those rules
    // in the same append; rules for matched components stay untouched.
    let rule_drafts = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .rules
            .iter()
            .filter(|rule| {
                rule.server
                    .is_some_and(|server| removed_server_rule_ids.contains(&server))
                    || rule
                        .skill
                        .is_some_and(|skill| removed_skill_rule_ids.contains(&skill))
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

    let result = json!({
        "plugin": plugin,
        "name": name,
        "version": version,
        "digest": digest,
        "commit": commit,
        "source": source,
        "servers": servers.iter().zip(&server_ids).map(|(server, id)| {
            let mut row = json!({"server": id, "name": server.name});
            match &server.transport {
                crate::plugins::PackageTransport::Http { url, .. } => {
                    row["url"] = json!(url);
                    row["transport"] = json!("streamable-http");
                }
                crate::plugins::PackageTransport::Stdio(stdio) => {
                    row["command"] = json!(stdio.command);
                    row["transport"] = json!("stdio");
                }
            }
            row
        }).collect::<Vec<_>>(),
        "skills": skills.iter().zip(&skill_ids).map(|(skill, id)| json!({
            "skill": id,
            "name": skill.name,
        })).collect::<Vec<_>>(),
        "skipped": skipped.clone(),
        // A recorded command answers only the User whose command it was.
        "user": account.id,
    });

    let package_dir = plugins.join(format!("{name}@{digest}"));
    // Whether these bytes were already on disk before this command published
    // them, and whether the record already names them. A failed append removes
    // only what this command published and no record names.
    let published_before = package_dir.is_dir();
    let recorded_before = replaced.as_ref().is_some_and(|old| old.digest == digest);
    let replaced_a_package = replaced.is_some();
    let mut drafts =
        Vec::with_capacity(2 + rule_drafts.len() + server_drafts.len() + skill_drafts.len());
    drafts.extend(rule_drafts);
    drafts.push(EventDraft::new(
        if replaced_a_package {
            EventKind::PluginUpdated
        } else {
            EventKind::PluginInstalled
        },
        Author::User(account.id),
        json!({
            "plugin": plugin,
            "name": name,
            "version": version,
            "digest": digest,
            "commit": commit,
            "source": source,
            "source_identity": source_identity,
            "servers": server_ids,
            "skills": skill_ids,
        }),
    ));
    drafts.extend(server_drafts);
    drafts.extend(skill_drafts);
    if !skipped.is_empty() || replaced.as_ref().is_some_and(|old| !old.skipped.is_empty()) {
        drafts.push(EventDraft::new(
            EventKind::PluginReported,
            Author::User(account.id),
            json!({"plugin": plugin, "skipped": skipped}),
        ));
    }
    // The bytes the record will name are written to this command's staging
    // directory and published before the record names them: a command that
    // answers success names bytes that are on disk, and a failed publish leaves
    // the record as it was. Publishing never writes into the directory the
    // Space already serves: an existing directory for the same digest stays.
    write_package(&staging, &files, &executables)
        .map_err(|_| ApiError::internal("cannot write the package"))?;
    if publish_package(&staging, &package_dir).is_err() {
        discard_staging(&staging);
        return Err(ApiError::internal("cannot publish the package"));
    }
    let appended = match append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            // The record did not change, so the bytes this command published
            // are an orphan. Remove them only when they were not there before
            // and no record names them: an orphan is harmless, deleting bytes
            // another command may be about to name is not.
            let absent = matches!(context.store.command(command_id).await, Ok(None));
            if !published_before && !recorded_before && absent {
                let _ = remove_package_dir(&package_dir);
            }
            return Err(error);
        }
    };
    context.mcp_tools.invalidate();
    if appended.existing {
        // Another copy of this command wrote the events while this one read the
        // package; its answer is the command's, and its cleanup is this one's
        // to finish if it stopped early.
        discard_staging(&staging);
    }
    // The replaced package's events are gone from the projection; its Vault
    // credentials and its bytes are the Space's, not the record's. A cleanup
    // that cannot finish is not an error: the record already changed, so the
    // answer carries the warning and a retry finishes the cleanup.
    let failures = if appended.existing || replaced_a_package {
        finish_recorded_cleanup(context, command_id).await
    } else {
        Vec::new()
    };
    if appended.existing {
        return Ok(warned_replay(
            recorded_outcome(context.store, command_id).await?,
            &failures,
        ));
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: with_cleanup(result, &failures),
        queued: Vec::new(),
        events: appended.events,
    })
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
    let installed: Vec<InstalledPackage> = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .plugins
            .iter()
            .map(|view| InstalledPackage {
                name: view.name.clone(),
                version: view.version.clone(),
                digest: view.digest.clone(),
                source: view.source.clone(),
                source_identity: view.source_identity.clone(),
            })
            .collect()
    };
    let mut view = crate::package_index::browse(
        &context.plugins.indexes,
        context.plugin_indexes,
        &installed,
        context.plugins.builtin_index,
        refresh,
    )
    .await;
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
pub(super) fn plugin_list(
    context: &CommandContext<'_>,
    _account: &Account,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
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
            packages.push(json!({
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
            }));
        }
        Ok(Value::Array(packages))
    })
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
    let _roles = context.roles.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        let _library = context.library.lock().await;
        let failures = finish_recorded_cleanup(context, command_id).await;
        require_still_administers(context, account, "only the Admin removes a package")?;
        return Ok(warned_replay(outcome, &failures));
    }
    // A removal takes skills away, so it takes the same lock a skill change
    // takes: its read and its append are one decision.
    let _library = context.library.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        let failures = finish_recorded_cleanup(context, command_id).await;
        require_still_administers(context, account, "only the Admin removes a package")?;
        return Ok(warned_replay(outcome, &failures));
    }
    require_still_administers(context, account, "only the Admin removes a package")?;
    // Package removal deletes rules in the same append. Serialize with rule
    // changes using the same `library` -> `approvals` order as Bot deletion.
    let _decisions = context.approvals.lock().await;
    let view = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .cloned()
    };
    let Some(view) = view else {
        // The package is not in the projection, but the record may still hold
        // the removal that took it away. A CLI retry carries a new command id,
        // so it cannot replay that command; what it can name is the package,
        // and finishing the removal needs no new event.
        let Some(removed) = removed_package(context, plugin).await? else {
            return Err(ApiError::not_found("no such package"));
        };
        let name = removed.name.clone();
        let failures = cleanup_removed_packages(context, std::slice::from_ref(&removed)).await;
        let result = json!({
            "plugin": plugin,
            "name": name,
            "user": account.id,
            "cleanup": if failures.is_empty() {
                CLEANUP_FINISHED.to_owned()
            } else {
                cleanup_warning(&failures)
            },
        });
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    let result = json!({
        "plugin": plugin,
        "name": view.name,
        "user": account.id,
    });
    let rule_drafts = {
        let state = context
            .state
            .lock()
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
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    context.mcp_tools.invalidate();
    // The record says the package is gone; its credentials and its bytes are
    // the Space's. A cleanup that cannot finish is not an error: the record
    // already changed, and the answer carries what is left for a retry.
    let failures = finish_recorded_cleanup(context, command_id).await;
    if appended.existing {
        return Ok(warned_replay(
            recorded_outcome(context.store, command_id).await?,
            &failures,
        ));
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: with_cleanup(result, &failures),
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
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // What a package offers changes with this switch, so its read and its
    // append are one decision under the same lock a library change takes.
    let _library = context.library.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .plugins
            .iter()
            .find(|view| view.plugin == plugin)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such package"))?
    };
    let result = json!({
        "plugin": plugin,
        "enabled": enabled,
        "user": account.id,
    });
    if view.enabled == enabled {
        // The package already stands as asked; the answer is recorded so a
        // retry cannot turn into a second change.
        context
            .store
            .record_command_result(command_id, &fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.store, command_id, &fingerprint, account).await?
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
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    context.mcp_tools.invalidate();
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// The staging directory one command writes its package into.
///
/// It is the command's, not the Space's: a retried or concurrent install never
/// writes into the directory the Space serves.
pub(super) fn staging_dir(plugins: &Path, command: Id) -> PathBuf {
    plugins.join(format!(".staging-{command}"))
}

/// Removes a command's staging directory, when one was left behind.
fn discard_staging(staging: &Path) {
    let _ = std::fs::remove_dir_all(staging);
}

/// Publishes a staged package under the directory the record names it by.
///
/// The final directory is never written into: it is either absent, renamed
/// from the staging directory, or already there for the same digest (another
/// command published it first), and then the staging directory is removed and
/// the published one stays.
pub(super) fn publish_package(staging: &Path, final_dir: &Path) -> std::io::Result<()> {
    if final_dir.is_dir() {
        discard_staging(staging);
        return Ok(());
    }
    match std::fs::rename(staging, final_dir) {
        Ok(()) => Ok(()),
        Err(error) => {
            discard_staging(staging);
            // The final directory may have appeared while the rename ran; the
            // package the digest names is the one that stays either way.
            if final_dir.is_dir() {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

/// One package's complete recorded cleanup history.
#[derive(Clone, Default)]
struct RemovedPackage {
    /// Every MCP server any recorded version brought.
    servers: Vec<Id>,
    /// Its latest name from `plugin.json`.
    name: String,
    /// Every digest any recorded version used.
    digests: Vec<String>,
}

impl RemovedPackage {
    /// Adds one recorded version to this package's cleanup history.
    fn remember(&mut self, name: &str, digest: &str, servers: &[Id]) {
        self.name = name.to_owned();
        if !self.digests.iter().any(|known| known == digest) {
            self.digests.push(digest.to_owned());
        }
        for server in servers {
            if !self.servers.contains(server) {
                self.servers.push(*server);
            }
        }
    }
}

/// The live package bytes and server credentials a cleanup must keep.
struct ActivePackages {
    /// The `(name, digest)` pairs currently installed.
    packages: HashSet<(String, String)>,
    /// The server ids currently connected.
    servers: HashSet<Id>,
}

/// Reads the full cleanup history of every package a command touched.
///
/// A retry may use a fresh command id, so the current command's diff is not
/// enough: every digest and server the stable package id ever named is read,
/// and the caller removes whichever are no longer active.
async fn recorded_removals(
    context: &CommandContext<'_>,
    command_id: Id,
) -> Result<Vec<RemovedPackage>, ApiError> {
    /// The page one record scan reads.
    const PAGE: usize = 256;
    let mut touched = HashSet::new();
    let mut histories: HashMap<Id, RemovedPackage> = HashMap::new();
    let mut cursor = Seq::ZERO;
    loop {
        let page = context
            .store
            .events_from(cursor, PAGE)
            .await
            .map_err(store_error)?;
        for event in &page.events {
            match event.kind {
                EventKind::PluginInstalled => {
                    let Ok(data) =
                        serde_json::from_value::<neha::record::PluginInstalled>(event.data.clone())
                    else {
                        continue;
                    };
                    if event.command == Some(command_id) {
                        touched.insert(data.plugin);
                    }
                    histories.entry(data.plugin).or_default().remember(
                        &data.name,
                        &data.digest,
                        &data.servers,
                    );
                }
                EventKind::PluginUpdated => {
                    let Ok(data) =
                        serde_json::from_value::<neha::record::PluginUpdated>(event.data.clone())
                    else {
                        continue;
                    };
                    if event.command == Some(command_id) {
                        touched.insert(data.plugin);
                    }
                    histories.entry(data.plugin).or_default().remember(
                        &data.name,
                        &data.digest,
                        &data.servers,
                    );
                }
                EventKind::PluginRemoved => {
                    let Ok(data) =
                        serde_json::from_value::<neha::record::PluginRemoved>(event.data.clone())
                    else {
                        continue;
                    };
                    if event.command == Some(command_id) {
                        touched.insert(data.plugin);
                    }
                }
                _ => {}
            }
        }
        if page.next <= cursor {
            break;
        }
        cursor = page.next;
    }
    Ok(touched
        .into_iter()
        .filter_map(|plugin| histories.remove(&plugin))
        .collect())
}

/// Reads one removed package's complete cleanup history.
///
/// The CLI retries a cleanup that did not finish with a fresh command id, so it
/// cannot name the command that removed the package; the package is what it can
/// name. Every install or update under that stable id contributes the digests
/// and servers a retry must clean.
async fn removed_package(
    context: &CommandContext<'_>,
    plugin: Id,
) -> Result<Option<RemovedPackage>, ApiError> {
    /// The page one record scan reads.
    const PAGE: usize = 256;
    let mut history: Option<RemovedPackage> = None;
    let mut removed = false;
    let mut cursor = Seq::ZERO;
    loop {
        let page = context
            .store
            .events_from(cursor, PAGE)
            .await
            .map_err(store_error)?;
        for event in &page.events {
            match event.kind {
                EventKind::PluginInstalled => {
                    let Ok(data) =
                        serde_json::from_value::<neha::record::PluginInstalled>(event.data.clone())
                    else {
                        continue;
                    };
                    if data.plugin == plugin {
                        history
                            .get_or_insert_with(RemovedPackage::default)
                            .remember(&data.name, &data.digest, &data.servers);
                    }
                }
                EventKind::PluginUpdated => {
                    let Ok(data) =
                        serde_json::from_value::<neha::record::PluginUpdated>(event.data.clone())
                    else {
                        continue;
                    };
                    if data.plugin == plugin {
                        history
                            .get_or_insert_with(RemovedPackage::default)
                            .remember(&data.name, &data.digest, &data.servers);
                    }
                }
                EventKind::PluginRemoved => {
                    let Ok(data) =
                        serde_json::from_value::<neha::record::PluginRemoved>(event.data.clone())
                    else {
                        continue;
                    };
                    if data.plugin == plugin {
                        removed = true;
                    }
                }
                _ => {}
            }
        }
        if page.next <= cursor {
            break;
        }
        cursor = page.next;
    }
    Ok(if removed { history } else { None })
}

/// Removes what recorded removals took out of the record but not out of the
/// Space: Vault credentials and package bytes, reporting what could not be
/// cleaned.
///
/// The current projection decides which bytes stay: a later command may have
/// installed the same name and digest again, and that installation is the
/// active package, so the cleanup of an older removal keeps its directory. Each
/// caller holds the library lock, so the projection cannot change under the
/// cleanup.
///
/// Every step is attempted even when one fails: the steps are idempotent, a
/// retry finishes what is left, and one failure must not hide another. What
/// failed is fixed text that never repeats a credential; the record already
/// changed, so the caller answers success with that text rather than an error.
async fn cleanup_removed_packages(
    context: &CommandContext<'_>,
    packages: &[RemovedPackage],
) -> Vec<String> {
    let mut failures = Vec::new();
    let active: Option<ActivePackages> = context
        .state
        .lock()
        .map(|state| ActivePackages {
            packages: state
                .plugins
                .iter()
                .map(|view| (view.name.clone(), view.digest.clone()))
                .collect(),
            servers: state.mcps.iter().map(|view| view.server).collect(),
        })
        .ok();
    let Some(active) = active else {
        // Without the projection, no directory can be told from the active
        // package's, so none of them is deleted.
        failures.push("the Space's state could not be read to finish the cleanup".to_owned());
        return failures;
    };
    let ActivePackages {
        packages: active_packages,
        servers: active_servers,
    } = active;
    for package in packages {
        for server in &package.servers {
            if active_servers.contains(server) {
                continue;
            }
            if context.secrets.discard_mcp_server(*server).await.is_err() {
                failures.push("an MCP server's Vault credential could not be discarded".to_owned());
            }
        }
    }
    let plugins = context.home.plugins_dir();
    for package in packages {
        for digest in &package.digests {
            // A currently-installed package of the same name and digest is the
            // active one: its bytes are not this cleanup's to delete.
            if active_packages.contains(&(package.name.clone(), digest.clone())) {
                continue;
            }
            if remove_package_dir(&plugins.join(format!("{}@{}", package.name, digest))).is_err() {
                failures.push("a package's files could not be deleted".to_owned());
            }
        }
    }
    failures
}

/// Finishes the cleanup one command's recorded removals need, and reports what
/// could not be finished.
///
/// A record that cannot be read is reported as a cleanup failure rather than a
/// command error: the caller's append already changed the record.
async fn finish_recorded_cleanup(context: &CommandContext<'_>, command_id: Id) -> Vec<String> {
    let packages = match recorded_removals(context, command_id).await {
        Ok(packages) => packages,
        Err(_) => return vec!["the record could not be read to finish the cleanup".to_owned()],
    };
    cleanup_removed_packages(context, &packages).await
}

/// Removes one package's directory, treating one that is already gone as
/// removed so a retried cleanup is idempotent.
fn remove_package_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The package files its stdio servers name as their command.
///
/// A command of the form `./<path>` names one file in the package; the install
/// publishes it executable, because extraction keeps every file as data and a
/// launch can only start an executable file. A bare-name command names a
/// program this machine provides, so it marks no package file.
fn package_executable_paths(
    servers: &[crate::plugins::PackageServer],
) -> std::collections::BTreeSet<String> {
    let mut paths = std::collections::BTreeSet::new();
    for server in servers {
        let crate::plugins::PackageTransport::Stdio(stdio) = &server.transport else {
            continue;
        };
        // The loader keeps a plugin-relative command in the one form
        // `./<normalized path>`; the file map is keyed by that same path.
        if let Some(relative) = stdio.command.strip_prefix("./")
            && !relative.is_empty()
        {
            paths.insert(relative.to_owned());
        }
    }

    paths
}

/// Writes one validated package under the directory that holds it.
///
/// A package path is relative and already free of `..`; every component is
/// checked once more, so a path another platform reads as absolute cannot
/// write outside the root. A failed write removes the directory, so a refused
/// install leaves no partial package behind.
fn write_package(
    root: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    executables: &std::collections::BTreeSet<String>,
) -> std::io::Result<()> {
    if let Err(error) = write_package_files(root, files, executables) {
        let _ = std::fs::remove_dir_all(root);
        return Err(error);
    }

    Ok(())
}

fn write_package_files(
    root: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    executables: &std::collections::BTreeSet<String>,
) -> std::io::Result<()> {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root)?;
    restrict(root, 0o700)?;
    for (path, bytes) in files {
        let mut target = root.to_path_buf();
        for part in path.split('/') {
            if !is_path_component(part) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "a package path is not a relative file path",
                ));
            }
            target.push(part);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, bytes)?;
        if executables.contains(path) {
            make_package_executable(root, &target)?;
        } else {
            restrict(&target, 0o600)?;
        }
    }

    Ok(())
}

/// Gives one package file the executable bit a stdio launch needs.
///
/// The file is checked before its mode changes: it must be the regular file
/// this command just wrote, inside the package root, and never a symlink. A
/// package path cannot name one today — every component is a plain file name
/// and the writer creates the file itself — but the launch must never execute
/// something the package did not bring. Unix carries the bit; another platform
/// resolves a command by its existence alone.
#[cfg(unix)]
fn make_package_executable(root: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = std::fs::symlink_metadata(target)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a package executable is not a regular file",
        ));
    }
    let root = std::fs::canonicalize(root)?;
    let resolved = std::fs::canonicalize(target)?;
    if !resolved.starts_with(&root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a package executable leaves the package's directory",
        ));
    }
    std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn make_package_executable(_root: &Path, _target: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Whether one slash-separated part of a package path names one file name.
fn is_path_component(part: &str) -> bool {
    if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
        return false;
    }
    let mut components = Path::new(part).components();
    matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

/// Sets one path's permissions on Unix. On another platform the home's own
/// permissions are all a Space can rely on.
#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{TestSpace, account};
    use super::*;

    #[tokio::test]
    async fn replay_cleanup_keeps_an_active_servers_credentials() {
        let space = TestSpace::open().await;
        let admin = account(true);
        let server = space
            .connect_server(admin.id, "active", "https://mcp.example")
            .await;
        let user = Id::new();
        space
            .secrets
            .store_mcp_credential(server, None, "space-token")
            .await
            .unwrap();
        space
            .secrets
            .store_mcp_credential(server, Some(user), "user-token")
            .await
            .unwrap();
        let removed = RemovedPackage {
            servers: vec![server],
            name: "old-package".to_owned(),
            digests: vec!["old-digest".to_owned()],
        };

        let failures = cleanup_removed_packages(&space.context(), &[removed]).await;

        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            space.secrets.mcp_credential(server, None).await.unwrap(),
            Some("space-token".to_owned())
        );
        assert_eq!(
            space
                .secrets
                .mcp_credential(server, Some(user))
                .await
                .unwrap(),
            Some("user-token".to_owned())
        );
    }
}

#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}
