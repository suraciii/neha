//! The `neha plugin` command family.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::plugin::{
    DirectoryEntryView, DirectorySearchView, IndexEntryView, PackageBrowseView, PackageIndexView,
    UrlInstallRequest, UrlPluginInput, UrlPreviewRequest, UrlPreviewView,
};
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    InstalledPackage, PluginEnabledResult, PluginInstallResult, PluginRemoveResult,
};
use neha_space::plugins::{PackageServerView, PackageView, builtin_update_needed, newer_version};

use super::{CleanupStyle, escape_text, print_cleanup};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum PluginCommand {
    /// Install a package from a source the Admin allows.
    ///
    /// A repository source is <url>@<40-or-64-hex-commit>[#<subdir>]: the
    /// commit is the 40- or 64-character lowercase hexadecimal object id of
    /// the commit to read, and a branch or tag is not a commit. #<subdir>
    /// optionally names the package directory inside the repository, such as
    /// plugins/weekly: a relative path with no `..` component. The package is
    /// read from that directory after the archive's wrapper directory is
    /// stripped; a missing or empty subdirectory is refused. A directory
    /// source is a plain path to a directory that holds plugin.json, read
    /// where it is; it is supported only on Linux, and on any other platform,
    /// install from a repository.
    ///
    /// The Admin lists the sources the Space allows under [plugins] sources
    /// in the Space's config.toml; a source the list does not allow is
    /// refused.
    ///
    /// A package is at most 200 files, 1024 entries in all (files and
    /// directories), 256 KiB per file, and 4 MiB per package; a package above
    /// one of those is refused with a report.
    ///
    /// The command first prints what the package brings, as `plugin show`
    /// does, and installs it only when that read succeeds.
    Install {
        /// The source the package comes from.
        source: String,
    },
    /// Print what a package brings, before or after installing it.
    ///
    /// An identifier names an installed package, read back from the bytes the
    /// install pinned. Anything else is a source, read without installing it;
    /// a source follows the install command's rules.
    Show {
        /// The package identifier, or the source the package comes from.
        target: String,
        /// Print the package details as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the installed packages and what they brought.
    List {
        /// Print the installed packages as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the configured package indexes and the packages they offer.
    ///
    /// The built-in official directory comes first when the Operator enabled
    /// it, followed by the configured indexes in their configured order. A
    /// cached index is reused unless `--refresh` asks each index to be read
    /// again.
    ///
    /// An index that does not answer is listed as unavailable with its reason,
    /// and the packages the other indexes offer are still shown. Every
    /// signed-in member may browse.
    Browse {
        /// Read each configured index again instead of using a cached copy.
        #[arg(long)]
        refresh: bool,
    },
    /// Search the Deployment's enabled public MCP directory on demand.
    ///
    /// The search asks the public directory the Operator enabled for the
    /// Deployment; it is off unless `[plugins] public_directory_kind` names
    /// one. Every signed-in member may search and preview a result; only the
    /// Admin may install a result for the Space. Results are bounded; the
    /// answer states when some entries were left out.
    ///
    /// To preview or install a result while custom MCP URLs are disabled,
    /// pass its address with `plugin preview-url` or `plugin install-url` and
    /// `--from-public-directory`: the Space still verifies the directory lists
    /// that address and its fixed headers.
    Search {
        /// What to search for; at least three characters.
        query: String,
    },
    /// Install a package an index offers, showing what it brings first.
    ///
    /// The command reads the package's preview, prints it as `plugin show`
    /// does, and installs it only when the preview succeeds. The digest and
    /// source the preview stated are passed to the install, so an index entry,
    /// or an archive, that changes between the two reads is refused rather
    /// than installed.
    ///
    /// A newer package already installed from the same index under the same
    /// name is updated in place: its installed digest is passed as a
    /// precondition, so a concurrent change is refused rather than overwritten.
    ///
    /// The index must be the built-in official directory or one the Operator
    /// configured; only the Admin may install a package.
    InstallIndex {
        /// The configured index base URL, or `builtin://official`.
        index: String,
        /// The package name in the index.
        name: String,
    },
    /// Read one inline MCP server URL and print what installing it would bring.
    ///
    /// The Space probes the server for its name, description, homepage, icon,
    /// and public tools, then synthesizes the exact package an install would
    /// add. Nothing is recorded. Only the Admin may preview, and the
    /// Deployment's custom MCP URL policy refuses a manual URL when the
    /// Operator disables it. Pass `--from-public-directory` for an address
    /// from `plugin search`; the Space still verifies the directory lists it.
    PreviewUrl {
        /// The Streamable HTTP MCP endpoint to read.
        url: String,
        /// The plugin name to use instead of the discovered one.
        #[arg(long)]
        name: Option<String>,
        /// Treat the URL as a public directory result.
        #[arg(long)]
        from_public_directory: bool,
        /// A fixed header from the directory result, as `Name: value` (repeatable).
        #[arg(long = "header", value_name = "NAME: VALUE")]
        headers: Vec<String>,
        /// The directory search query that returned the entry.
        #[arg(long, value_name = "QUERY", requires = "from_public_directory")]
        directory_query: Option<String>,
    },
    /// Install one inline MCP server URL, showing what it brings first.
    ///
    /// The command reads the URL's preview, prints it as `plugin show` does,
    /// and installs only the exact inputs and digest the preview stated, so a
    /// changed URL or metadata is refused rather than installed. The package
    /// takes the standard plugin pipeline and enters the Add flow.
    ///
    /// A terminal is asked to confirm; `--yes` is the explicit answer for a
    /// script. Only the Admin may install, and the Deployment's custom MCP URL
    /// policy refuses a manual URL when the Operator disables it. Pass
    /// `--from-public-directory` for an address from `plugin search`; the Space
    /// still verifies the directory lists it.
    InstallUrl {
        /// The Streamable HTTP MCP endpoint to install.
        url: String,
        /// The plugin name to use instead of the discovered one.
        #[arg(long)]
        name: Option<String>,
        /// Treat the URL as a public directory result.
        #[arg(long)]
        from_public_directory: bool,
        /// A fixed header from the directory result, as `Name: value` (repeatable).
        #[arg(long = "header", value_name = "NAME: VALUE")]
        headers: Vec<String>,
        /// The directory search query that returned the entry.
        #[arg(long, value_name = "QUERY", requires = "from_public_directory")]
        directory_query: Option<String>,
        /// Install without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Remove a package and everything it brought.
    Remove {
        /// The package identifier.
        plugin: Id,
    },
    /// Let the Space offer a package's servers and skills again.
    Enable {
        /// The package identifier.
        plugin: Id,
    },
    /// Stop the Space offering a package's servers and skills.
    Disable {
        /// The package identifier.
        plugin: Id,
    },
}

/// Installs and manages Agent Plugins packages.
pub(super) async fn run(command: PluginCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        PluginCommand::Install { source } => {
            // What the install would bring is read first and printed here, so
            // the report precedes the change. The digest it read is passed to
            // the install, so a source that changes between the two reads is
            // refused instead of recorded after another report.
            let preview: PackageView = client::command_typed(
                &credential,
                CommandCall::PluginPreview {
                    source: source.clone(),
                },
            )
            .await?;
            let digest = preview.digest.clone();
            println!("Will install:");
            print!("{}", package_report(&preview));
            let result: PluginInstallResult = client::command_typed(
                &credential,
                CommandCall::PluginInstallPinned { source, digest },
            )
            .await?;
            println!();
            // The install plans again against the state it writes to, so a
            // concurrent change can make it bring a different set; say so.
            if let Some(delta) = install_delta(&preview, &result) {
                print!("{delta}");
            }
            println!(
                "Installed package {} ({}{}).",
                result.plugin,
                result.name,
                result
                    .version
                    .as_deref()
                    .map_or_else(String::new, |version| format!(" {version}"))
            );
            print_cleanup(result.cleanup.as_deref(), CleanupStyle::Detail);
        }
        PluginCommand::Show { target, json } => {
            // A target with a path shape is a source, so a directory whose name
            // is identifier-shaped can still be read with `./`.
            let is_source = target.contains(['/', '\\'])
                || target.starts_with('.')
                || target.parse::<Id>().is_err();
            let result: PackageView = if is_source {
                client::command_typed(&credential, CommandCall::PluginPreview { source: target })
                    .await?
            } else {
                let plugin = target
                    .parse::<Id>()
                    .map_err(|_| anyhow::anyhow!("a package identifier"))?;
                client::command_typed(&credential, CommandCall::PluginDetail { plugin }).await?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", package_report(&result));
            }
        }
        PluginCommand::List { json } => {
            let list: Vec<InstalledPackage> =
                client::command_typed(&credential, CommandCall::PluginList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for row in plugin_rows(&list) {
                println!("{row}");
            }
        }
        PluginCommand::Browse { refresh } => {
            let view: PackageBrowseView =
                client::command_typed(&credential, CommandCall::PluginBrowse { refresh }).await?;
            for line in browse_lines(&view) {
                println!("{line}");
            }
        }
        PluginCommand::Search { query } => {
            let view: DirectorySearchView =
                client::command_typed(&credential, CommandCall::PublicDirectorySearch { query })
                    .await?;
            for line in search_lines(&view) {
                println!("{line}");
            }
        }
        PluginCommand::InstallIndex { index, name } => {
            // Mirror `plugin install`: preview first, print what the package
            // brings, then install the exact digest and source the preview
            // stated. A newer same-index installed package is an update, so its
            // installed digest goes along as the update precondition.
            let preview: PackageView = client::command_typed(
                &credential,
                CommandCall::PluginPreviewIndex {
                    index: index.clone(),
                    name: name.clone(),
                },
            )
            .await?;
            let installed: Vec<InstalledPackage> =
                client::command_typed(&credential, CommandCall::PluginList).await?;
            println!("Will install:");
            print!("{}", package_report(&preview));
            let call = install_index_call(index, name, &preview, &installed);
            let result: PluginInstallResult = client::command_typed(&credential, call).await?;
            println!();
            // The install plans again against the state it writes to, so a
            // concurrent change can make it bring a different set; say so.
            if let Some(delta) = install_delta(&preview, &result) {
                print!("{delta}");
            }
            println!(
                "Installed package {} ({}{}).",
                result.plugin,
                result.name,
                result
                    .version
                    .as_deref()
                    .map_or_else(String::new, |version| format!(" {version}"))
            );
            print_cleanup(result.cleanup.as_deref(), CleanupStyle::Detail);
        }
        PluginCommand::PreviewUrl {
            url,
            name,
            from_public_directory,
            headers,
            directory_query,
        } => {
            let explicit_headers = parse_url_headers(&headers)?;
            let (entry, directory_query) = if from_public_directory {
                directory_entry_for_url(
                    &credential,
                    &url,
                    name.as_deref(),
                    directory_query.as_deref(),
                )
                .await?
            } else {
                (None, directory_query)
            };
            let preview: UrlPreviewView = client::command_typed(
                &credential,
                url_preview_call(
                    url,
                    name,
                    from_public_directory,
                    explicit_headers,
                    entry.as_ref(),
                    directory_query,
                ),
            )
            .await?;
            print!("{}", url_preview_report(&preview));
        }
        PluginCommand::InstallUrl {
            url,
            name,
            from_public_directory,
            headers,
            directory_query,
            yes,
        } => {
            // Mirror `plugin install-index`: read the preview, print what the
            // package brings, ask the operator to confirm, then install the
            // exact inputs and digest the preview stated.
            let explicit_headers = parse_url_headers(&headers)?;
            let (entry, directory_query) = if from_public_directory {
                directory_entry_for_url(
                    &credential,
                    &url,
                    name.as_deref(),
                    directory_query.as_deref(),
                )
                .await?
            } else {
                (None, directory_query)
            };
            let preview: UrlPreviewView = client::command_typed(
                &credential,
                url_preview_call(
                    url,
                    name,
                    from_public_directory,
                    explicit_headers,
                    entry.as_ref(),
                    directory_query,
                ),
            )
            .await?;
            println!("Will install:");
            print!("{}", url_preview_report(&preview));
            let stdin = std::io::stdin();
            confirm_url_install(
                &preview.plugin,
                yes,
                stdin.is_terminal(),
                &mut stdin.lock(),
                &mut std::io::stdout(),
            )?;
            let installed: Vec<InstalledPackage> =
                client::command_typed(&credential, CommandCall::PluginList).await?;
            let call = url_install_call(&preview, &installed);
            let result: PluginInstallResult = client::command_typed(&credential, call).await?;
            println!();
            if let Some(delta) = install_delta(&preview.package, &result) {
                print!("{delta}");
            }
            println!(
                "Installed package {} ({}{}).",
                result.plugin,
                result.name,
                result
                    .version
                    .as_deref()
                    .map_or_else(String::new, |version| format!(" {version}"))
            );
            print_cleanup(result.cleanup.as_deref(), CleanupStyle::Detail);
        }
        PluginCommand::Remove { plugin } => {
            let result: PluginRemoveResult =
                client::command_typed(&credential, CommandCall::PluginRemove { plugin }).await?;
            println!("Removed package {}.", result.name);
            print_cleanup(result.cleanup.as_deref(), CleanupStyle::Retry);
        }
        PluginCommand::Enable { plugin } | PluginCommand::Disable { plugin } => {
            let enabled = matches!(command, PluginCommand::Enable { .. });
            let call = if enabled {
                CommandCall::PluginEnable { plugin }
            } else {
                CommandCall::PluginDisable { plugin }
            };
            let _: PluginEnabledResult = client::command_typed(&credential, call).await?;
            println!(
                "Package {plugin} is {}.",
                if enabled { "enabled" } else { "disabled" }
            );
        }
    }

    Ok(())
}

/// States one package the way `plugin show` reports it.
///
/// The Space's answer is the source of truth: the same fields are shown for an
/// installed package and for a source the install would read, so a reader
/// compares them without learning two shapes.
fn package_report(view: &PackageView) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    match &view.version {
        Some(version) => writeln!(
            out,
            "Package {} {}",
            escape_text(&view.name),
            escape_text(version)
        )
        .unwrap(),
        None => writeln!(out, "Package {}", escape_text(&view.name)).unwrap(),
    }
    if let Some(description) = view.description.as_deref() {
        writeln!(out, "  {}", escape_text(description)).unwrap();
    }
    if let Some(author) = view.author.as_deref() {
        writeln!(out, "  author: {}", escape_text(author)).unwrap();
    }
    if let Some(homepage) = view.homepage.as_deref() {
        writeln!(out, "  homepage: {}", escape_text(homepage)).unwrap();
    }
    writeln!(out, "  source: {}", escape_text(&view.source)).unwrap();
    if let Some(commit) = view.commit.as_deref() {
        writeln!(out, "  commit: {}", escape_text(commit)).unwrap();
    }
    writeln!(out, "  digest: {}", escape_text(&view.digest)).unwrap();
    if let Some(enabled) = view.enabled {
        writeln!(out, "  {}", if enabled { "enabled" } else { "disabled" }).unwrap();
    }
    if let Some(engines) = view.engines.as_deref() {
        writeln!(out, "  requires Neha {}", escape_text(engines)).unwrap();
        if !view.compatible {
            writeln!(out, "  not compatible with this Space's Neha version").unwrap();
        }
    }
    if view.servers.is_empty() {
        writeln!(out, "  servers: -").unwrap();
    }
    for server in &view.servers {
        // A server row carries its transport's fields: an HTTP server's
        // address, or a stdio server's command.
        writeln!(
            out,
            "  server: {} ({})",
            escape_text(&server.name),
            package_server_reach(server)
        )
        .unwrap();
    }
    if view.skills.is_empty() {
        writeln!(out, "  skills: -").unwrap();
    }
    for skill in &view.skills {
        let name = escape_text(&skill.name);
        if skill.description.is_empty() {
            writeln!(out, "  skill: {name}").unwrap();
        } else {
            writeln!(out, "  skill: {name} ({})", escape_text(&skill.description)).unwrap();
        }
    }
    for skipped in &view.skipped {
        writeln!(out, "  skipped: {}", escape_text(skipped)).unwrap();
    }

    out
}

/// The way one package server states where it is reached.
fn package_server_reach(server: &PackageServerView) -> String {
    if server.transport != "stdio" {
        return escape_text(server.url.as_deref().unwrap_or_default());
    }
    let mut line = String::from("stdio");
    if let Some(command) = server.command.as_deref() {
        line.push(' ');
        line.push_str(&escape_text(command));
    }
    line
}

/// The way one install answer's server states where it is reached.
fn install_server_reach(server: &neha_space::commands::responses::PluginInstallServer) -> String {
    let transport = server.transport;
    if transport != Some(neha::record::McpTransport::Stdio) {
        return escape_text(server.url.as_deref().unwrap_or_default());
    }
    let mut line = String::from("stdio");
    if let Some(command) = server.command.as_deref() {
        line.push(' ');
        line.push_str(&escape_text(command));
    }
    line
}

/// Returns what an install brought that the preview did not show.
///
/// A preview plans against the state it read. The install plans again under the
/// library lock, so another client's change can make the accepted servers,
/// skills, or skipped parts differ. The answer states the difference rather
/// than leaving the earlier report as the last word.
fn install_delta(preview: &PackageView, result: &PluginInstallResult) -> Option<String> {
    let mut preview_servers: Vec<(String, String, String)> = preview
        .servers
        .iter()
        .map(|server| {
            (
                server.name.clone(),
                server.transport.clone(),
                server
                    .url
                    .clone()
                    .or_else(|| server.command.clone())
                    .unwrap_or_default(),
            )
        })
        .collect();
    let mut installed_servers: Vec<(String, String, String)> = result
        .servers
        .iter()
        .map(|server| {
            (
                server.name.clone(),
                server
                    .transport
                    .map(|transport| transport.as_str().to_owned())
                    .unwrap_or_default(),
                server
                    .url
                    .clone()
                    .or_else(|| server.command.clone())
                    .unwrap_or_default(),
            )
        })
        .collect();
    let mut preview_skills: Vec<&str> = preview
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();
    let mut installed_skills: Vec<&str> = result
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();
    // A preview and the install that follows can list the same set in another
    // order; only a different set is a difference worth reporting.
    preview_servers.sort();
    installed_servers.sort();
    preview_skills.sort_unstable();
    installed_skills.sort_unstable();
    let same = preview_servers == installed_servers
        && preview_skills == installed_skills
        && preview.skipped == result.skipped;
    if same {
        return None;
    }
    let mut text = String::from("The install brought a different set than it showed:\n");
    for row in &result.servers {
        text.push_str(&format!("  server: {}\n", install_server_reach(row)));
    }
    for row in &result.skills {
        text.push_str(&format!("  skill: {}\n", escape_text(&row.name)));
    }
    for line in &result.skipped {
        text.push_str(&format!("  skipped: {}\n", escape_text(line)));
    }

    Some(text)
}

/// One row per package: package, name, version, commit, digest, enabled, and
/// what it brought.
fn plugin_rows(list: &[InstalledPackage]) -> Vec<String> {
    list.iter()
        .map(|row| {
            let names = |names: Vec<&str>| -> String {
                if names.is_empty() {
                    "-".to_owned()
                } else {
                    names.join(", ")
                }
            };
            format!(
                "{}  {}  {}  {}  digest: {}  {}  servers: {}  skills: {}",
                row.plugin,
                escape_text(&row.name),
                row.version.as_deref().unwrap_or("-"),
                row.commit.as_deref().unwrap_or("-"),
                row.digest,
                if row.enabled { "enabled" } else { "disabled" },
                names(
                    row.servers
                        .iter()
                        .map(|server| server.name.as_str())
                        .collect()
                ),
                names(row.skills.iter().map(|skill| skill.name.as_str()).collect())
            )
        })
        .collect()
}

/// One line per index and one indented line per package that index offers.
///
/// Every field an index or package supplies is escaped: a name, description,
/// or error may hold a newline or a terminal escape, and each row stays one
/// line the reader's terminal cannot rewrite.
fn browse_lines(view: &PackageBrowseView) -> Vec<String> {
    let mut lines = Vec::new();
    for (position, index) in view.indexes.iter().enumerate() {
        lines.push(format!(
            "{}  {}",
            escape_text(&index.url),
            index_state_label(index)
        ));
        for entry in view.packages.iter().filter(|entry| entry.index == position) {
            lines.push(format!("  {}", browse_package_row(entry)));
        }
    }
    // A package whose index the answer does not list cannot be placed under
    // one; show it rather than dropping it.
    for entry in view
        .packages
        .iter()
        .filter(|entry| entry.index >= view.indexes.len())
    {
        lines.push(format!("  {}", browse_package_row(entry)));
    }
    if view.truncated {
        lines.push("The list is truncated; some packages are not shown.".to_owned());
    }

    lines
}

/// The readiness one index row states, with the reason it is unavailable.
fn index_state_label(index: &PackageIndexView) -> String {
    match (index.state.as_str(), index.error.as_deref()) {
        ("ready", _) => "ready".to_owned(),
        (state, Some(error)) => format!("{} ({})", escape_text(state), escape_text(error)),
        (state, None) => escape_text(state),
    }
}

/// One line per public directory entry, with the directory's verification
/// label and the MCP address to preview or install.
///
/// Every field the directory supplies is escaped: a name, description, or
/// address may hold a newline or a terminal escape, and each row stays one
/// line the reader's terminal cannot rewrite.
fn search_lines(view: &DirectorySearchView) -> Vec<String> {
    if view.entries.is_empty() {
        return vec!["The public directory returned no matches.".to_owned()];
    }
    let mut lines: Vec<String> = vec![format!(
        "Directory query: {}",
        escape_text(view.query.trim())
    )];
    lines.extend(view.entries.iter().map(directory_entry_row));
    if view.truncated {
        lines.push("Some directory results are omitted.".to_owned());
    }
    lines
}

/// The way one public directory entry states its name, verification, address,
/// sign-in requirement, and purpose.
fn directory_entry_row(entry: &DirectoryEntryView) -> String {
    let verification = if entry.first_party {
        "official domain verified"
    } else if entry.official {
        "official publisher"
    } else {
        "community registry"
    };
    let mut row = format!(
        "{}  {}  {}",
        escape_text(&entry.name),
        entry
            .version
            .as_deref()
            .map_or_else(|| "-".to_owned(), escape_text),
        verification
    );
    if entry.auth_required {
        row.push_str("  sign-in required");
    }
    row.push_str("  ");
    row.push_str(&escape_text(&entry.mcp_url));
    if !entry.headers.is_empty() {
        let mut names: Vec<&str> = entry.headers.keys().map(String::as_str).collect();
        names.sort_unstable();
        row.push_str("  headers: ");
        row.push_str(&escape_text(&names.join(", ")));
    }
    if let Some(description) = entry.description.as_deref() {
        row.push_str("  ");
        row.push_str(&escape_text(description));
    }
    row
}

/// The way one offered package states its name, version, status, and purpose.
fn browse_package_row(entry: &IndexEntryView) -> String {
    let mut row = format!(
        "{}  {}",
        escape_text(&entry.name),
        entry
            .version
            .as_deref()
            .map_or_else(|| "-".to_owned(), escape_text)
    );
    if entry.installed {
        row.push_str("  installed");
        if let Some(version) = entry.installed_version.as_deref() {
            row.push(' ');
            row.push_str(&escape_text(version));
        }
    }
    if entry.update_available {
        row.push_str("  update available");
    }
    if let Some(description) = entry.description.as_deref() {
        row.push_str("  ");
        row.push_str(&escape_text(description));
    }

    row
}

/// The pinned install call one index install makes after its preview.
///
/// The preview's digest and source are the preconditions the install checks.
/// A newer package installed from the same index under the same name is an
/// update, so its installed digest travels as the update precondition; a
/// same-name package from another source is a replacement, whose old digest
/// would be refused as a stale update.
fn install_index_call(
    index: String,
    name: String,
    preview: &PackageView,
    installed: &[InstalledPackage],
) -> CommandCall {
    CommandCall::PluginInstallIndex {
        expected_digest: preview.digest.clone(),
        expected_source: preview.source.clone(),
        expected_installed_digest: installed_update_digest(
            installed,
            &index,
            &preview.name,
            &preview.digest,
            preview.version.as_deref(),
        ),
        index,
        name,
    }
}

/// The installed digest an index install updates from.
///
/// A package from the same index under the same name is an update only when
/// the offered package supersedes the installed one. A built-in official
/// package is judged by its content digest and the monotonic release version:
/// a changed digest updates unless the installed version is newer. A package
/// from any other index updates only when the offered version is newer.
fn installed_update_digest(
    installed: &[InstalledPackage],
    index: &str,
    name: &str,
    offered_digest: &str,
    offered_version: Option<&str>,
) -> Option<String> {
    let identity = if index == neha_space::builtin_plugins::OFFICIAL {
        neha_space::builtin_plugins::OFFICIAL.to_owned()
    } else {
        neha_space::plugins::index_source_identity(index)
    };
    let is_official = index == neha_space::builtin_plugins::OFFICIAL;
    installed
        .iter()
        .find(|package| {
            package.name == name
                && package.source_identity.as_deref() == Some(identity.as_str())
                && if is_official {
                    builtin_update_needed(
                        offered_digest,
                        offered_version,
                        &package.digest,
                        package.version.as_deref(),
                    )
                } else {
                    newer_version(offered_version, package.version.as_deref())
                }
        })
        .map(|package| package.digest.clone())
}

/// The queries one CLI provenance lookup tries, matching the Space's own
/// `provenance_queries` order: the search hint, the endpoint's host, and the
/// plugin name, each long enough for a directory search and deduplicated.
fn directory_lookup_queries(hint: Option<&str>, url: &str, name: Option<&str>) -> Vec<String> {
    let host = reqwest::Url::parse(url.trim())
        .ok()
        .and_then(|address| address.host_str().map(str::to_owned));
    let mut queries = Vec::new();
    for candidate in [hint, host.as_deref(), name].into_iter().flatten() {
        let trimmed = candidate.trim();
        if trimmed.chars().count() < 3 {
            continue;
        }
        if queries
            .iter()
            .any(|known: &String| known.eq_ignore_ascii_case(trimmed))
        {
            continue;
        }
        queries.push(trimmed.to_owned());
        if queries.len() == 3 {
            break;
        }
    }
    queries
}

/// Resolves the directory entry a URL names so the CLI carries the same
/// metadata and fixed headers the Web UI passes into `plugin_preview_url`.
///
/// The Space only accepts a directory claim when the address and its fixed
/// headers exactly match the directory's answer. The CLI reads the entry from
/// the directory instead of asking the reader to retype header values or
/// losing `auth_required`, `version`, `description`, and `homepage`. An
/// explicit `--header` overrides the directory's headers; `--directory-query`
/// supplies the search hint when the host/name do not find the entry.
async fn directory_entry_for_url(
    credential: &Credential,
    url: &str,
    name: Option<&str>,
    hint: Option<&str>,
) -> Result<(Option<neha::plugin::DirectoryEntryView>, Option<String>)> {
    let wanted = neha::config::normalize_oauth_client_url(url);
    for query in directory_lookup_queries(hint, url, name) {
        let view: DirectorySearchView = client::command_typed(
            credential,
            CommandCall::PublicDirectorySearch {
                query: query.clone(),
            },
        )
        .await?;
        if let Some(entry) = view.entries.into_iter().find(|entry| {
            let known = neha::config::normalize_oauth_client_url(&entry.mcp_url);
            known.is_some() && known == wanted
        }) {
            return Ok((Some(entry), Some(query)));
        }
    }
    Ok((
        None,
        hint.map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
    ))
}

/// The preview call `plugin preview-url` and `plugin install-url` send.
fn url_preview_call(
    url: String,
    name: Option<String>,
    from_public_directory: bool,
    explicit_headers: BTreeMap<String, String>,
    directory_entry: Option<&neha::plugin::DirectoryEntryView>,
    directory_query: Option<String>,
) -> CommandCall {
    let headers = if !explicit_headers.is_empty() {
        explicit_headers
    } else {
        directory_entry
            .map(|entry| entry.headers.clone())
            .unwrap_or_default()
    };
    CommandCall::PluginPreviewUrl(UrlPreviewRequest {
        url,
        name,
        version: directory_entry.and_then(|entry| entry.version.clone()),
        description: directory_entry.and_then(|entry| entry.description.clone()),
        homepage: directory_entry.and_then(|entry| entry.homepage.clone()),
        headers,
        auth_required: directory_entry.map(|entry| entry.auth_required),
        from_public_directory,
        directory_query,
    })
}

/// Parses repeatable `--header 'Name: value'` directory provenance headers.
fn parse_url_headers(raw: &[String]) -> Result<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    for line in raw {
        let Some((name, value)) = line.split_once(':') else {
            bail!("a directory header must be written as `Name: value`");
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || name.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
            bail!("a directory header name must be a non-empty HTTP header name");
        }
        if value.chars().any(char::is_control) {
            bail!("a directory header value cannot carry control characters");
        }
        headers.insert(name.to_owned(), value.to_owned());
    }
    Ok(headers)
}

/// The pinned install call one URL install makes after its preview.
///
/// The preview's resolved inputs and digest are the preconditions the install
/// checks. A newer package installed from the same URL identity under the same
/// name is an update, so its installed digest travels as the update
/// precondition; a same-name package from another source is a replacement,
/// whose old digest would be refused as a stale update.
fn url_install_call(preview: &UrlPreviewView, installed: &[InstalledPackage]) -> CommandCall {
    let identity = neha_space::plugins::url_source_identity(&preview.plugin.url);
    let expected_installed_digest = installed
        .iter()
        .find(|package| {
            package.name == preview.plugin.name
                && identity
                    .as_deref()
                    .is_some_and(|identity| package.source_identity.as_deref() == Some(identity))
                && newer_version(
                    preview.plugin.version.as_deref(),
                    package.version.as_deref(),
                )
        })
        .map(|package| package.digest.clone());

    CommandCall::PluginInstallUrl(UrlInstallRequest {
        plugin: preview.plugin.clone(),
        expected_digest: preview.package.digest.clone(),
        expected_installed_digest,
    })
}

/// States what one URL preview found, as `plugin preview-url` reports it.
///
/// The package report is the same one every preview prints; the URL flow adds
/// the sign-in facts and the public tool summaries the probe read. The icon's
/// bytes and a header's value are never printed: the report names that an icon
/// is present and which safe headers the package configures.
fn url_preview_report(view: &UrlPreviewView) -> String {
    use std::fmt::Write as _;

    let mut out = package_report(&view.package);
    if view.plugin.icon.is_some() {
        writeln!(out, "  icon: provided").unwrap();
    }
    writeln!(
        out,
        "  sign-in required: {}",
        if view.plugin.auth_required {
            "yes"
        } else {
            "no"
        }
    )
    .unwrap();
    if let Some(name) = view.resource_name.as_deref() {
        writeln!(out, "  sign-in service: {}", escape_text(name)).unwrap();
    }
    if let Some(documentation) = view.resource_documentation.as_deref() {
        writeln!(out, "  sign-in docs: {}", escape_text(documentation)).unwrap();
    }
    if !view.plugin.headers.is_empty() {
        let mut names: Vec<&str> = view.plugin.headers.keys().map(String::as_str).collect();
        names.sort_unstable();
        writeln!(out, "  headers: {}", escape_text(&names.join(", "))).unwrap();
    }
    if view.tool_count == 0 {
        writeln!(out, "  tools: -").unwrap();
    } else {
        writeln!(out, "  tools: {}", view.tool_count).unwrap();
        for tool in &view.tools {
            if tool.description.is_empty() {
                writeln!(out, "    tool: {}", escape_text(&tool.name)).unwrap();
            } else {
                writeln!(
                    out,
                    "    tool: {} ({})",
                    escape_text(&tool.name),
                    escape_text(&tool.description)
                )
                .unwrap();
            }
        }
        if view.tool_count > view.tools.len() {
            writeln!(
                out,
                "    and {} more tools",
                view.tool_count - view.tools.len()
            )
            .unwrap();
        }
    }

    out
}

/// Prints what one URL install is about to record and asks for confirmation.
///
/// `--yes` is the explicit answer for a script. A terminal must type `yes`;
/// closing the input or answering anything else leaves the Space unchanged.
fn confirm_url_install(
    plugin: &UrlPluginInput,
    yes: bool,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!(
            "installing a URL package is not confirmed: stdin is not a terminal; pass --yes to install without a prompt"
        );
    }
    write!(
        output,
        "Install MCP server {} at {}? Type yes to confirm: ",
        escape_text(&plugin.name),
        escape_text(&plugin.url)
    )?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 || answer.trim() != "yes" {
        bail!("installing the URL package is not confirmed: answer yes to install it");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use clap::{CommandFactory as _, Parser as _};
    use neha::id::Id;
    use neha::plugin::{DirectoryEntryView, DirectorySearchView, UrlPluginInput, UrlPreviewView};
    use neha::plugin::{IndexEntryView, PackageBrowseView, PackageIndexView};
    use neha::surface::CommandCall;
    use neha_space::commands::responses::{
        InstalledPackage, InstalledPackageServer, InstalledPackageSkill, PluginInstallResult,
        PluginInstallServer, PluginInstallSkill,
    };
    use neha_space::plugins::{PackageServerView, PackageSkillView, PackageView};
    use serde_json::json;

    use super::super::Cli;
    use super::{
        PluginCommand, browse_lines, confirm_url_install, directory_lookup_queries, install_delta,
        install_index_call, installed_update_digest, package_report, parse_url_headers,
        plugin_rows, search_lines, url_install_call, url_preview_call, url_preview_report,
    };
    use crate::cli::Top;

    /// A package with every field a report reads, in the default state.
    fn package(name: &str) -> PackageView {
        PackageView {
            plugin: None,
            enabled: None,
            name: name.to_owned(),
            version: None,
            description: None,
            author: None,
            homepage: None,
            digest: "a".repeat(64),
            commit: None,
            source: "https://example.com/reports".to_owned(),
            engines: None,
            compatible: true,
            icon: None,
            preview: None,
            servers: Vec::new(),
            skills: Vec::new(),
            setup: None,
            skipped: Vec::new(),
        }
    }

    /// An install answer with every field the delta reads.
    fn install_result() -> PluginInstallResult {
        PluginInstallResult {
            plugin: Id::new(),
            name: "reports".to_owned(),
            version: Some("1.2.0".to_owned()),
            digest: "a".repeat(64),
            commit: None,
            source: "https://example.com/reports".to_owned(),
            servers: Vec::new(),
            skills: Vec::new(),
            skipped: Vec::new(),
            cleanup: None,
            user: Id::new(),
        }
    }

    /// One installed package row with the fields the CLI reads.
    fn installed_package(
        name: &str,
        source_identity: Option<&str>,
        digest: &str,
    ) -> InstalledPackage {
        InstalledPackage {
            plugin: Id::new(),
            name: name.to_owned(),
            version: Some("1.2.0".to_owned()),
            commit: None,
            digest: digest.to_owned(),
            source: "https://example.com/reports".to_owned(),
            source_identity: source_identity.map(ToOwned::to_owned),
            enabled: true,
            servers: Vec::new(),
            skills: Vec::new(),
            icon: None,
        }
    }

    #[test]
    fn plugin_install_help_states_the_limits_and_source_rules() {
        let mut cli = Cli::command();
        let plugin = cli.find_subcommand_mut("plugin").expect("a plugin command");
        let install = plugin
            .find_subcommand_mut("install")
            .expect("a plugin install command");
        // Help wraps to the terminal; compare phrases, not line breaks.
        let help = install
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for stated in [
            "200 files",
            "1024 entries in all (files and directories)",
            "256 KiB per file",
            "4 MiB per package",
            "<url>@<40-or-64-hex-commit>",
            "#<subdir>",
            "after the archive's wrapper directory is stripped",
            "40- or 64-character lowercase hexadecimal object id",
            "A directory source is a plain path",
            "supported only on Linux",
            "install from a repository",
            "[plugins] sources",
            "first prints what the package brings",
        ] {
            assert!(
                help.contains(stated),
                "`plugin install --help` does not state {stated:?}:\n{help}"
            );
        }
    }

    #[test]
    fn plugin_show_help_names_an_identifier_and_a_source() {
        let mut cli = Cli::command();
        let plugin = cli.find_subcommand_mut("plugin").expect("a plugin command");
        let show = plugin
            .find_subcommand_mut("show")
            .expect("a plugin show command");
        let help = show
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for stated in [
            "An identifier names an installed package",
            "read back from the bytes the install pinned",
            "Anything else is a source, read without installing it",
            "a source follows the install command's rules",
        ] {
            assert!(
                help.contains(stated),
                "`plugin show --help` does not state {stated:?}:\n{help}"
            );
        }
    }

    #[test]
    fn plugin_browse_and_install_index_parse_their_arguments() {
        let parsed = Cli::try_parse_from(["neha", "plugin", "browse", "--refresh"]).unwrap();
        let Top::Plugin {
            command: PluginCommand::Browse { refresh },
        } = parsed.command
        else {
            panic!("expected plugin browse");
        };
        assert!(refresh);
        let plain = Cli::try_parse_from(["neha", "plugin", "browse"]).unwrap();
        let Top::Plugin {
            command: PluginCommand::Browse { refresh },
        } = plain.command
        else {
            panic!("expected plugin browse");
        };
        assert!(!refresh);

        let parsed = Cli::try_parse_from([
            "neha",
            "plugin",
            "install-index",
            "https://index.example.com",
            "reports",
        ])
        .unwrap();
        let Top::Plugin {
            command: PluginCommand::InstallIndex { index, name },
        } = parsed.command
        else {
            panic!("expected plugin install-index");
        };
        assert_eq!(index, "https://index.example.com");
        assert_eq!(name, "reports");

        let parsed = Cli::try_parse_from([
            "neha",
            "plugin",
            "preview-url",
            "https://mcp.example.com/mcp",
            "--name",
            "reports",
        ])
        .unwrap();
        let Top::Plugin {
            command:
                PluginCommand::PreviewUrl {
                    url,
                    name,
                    from_public_directory,
                    ..
                },
        } = parsed.command
        else {
            panic!("expected plugin preview-url");
        };
        assert_eq!(url, "https://mcp.example.com/mcp");
        assert_eq!(name.as_deref(), Some("reports"));
        assert!(!from_public_directory);

        let parsed = Cli::try_parse_from([
            "neha",
            "plugin",
            "install-url",
            "https://mcp.example.com/mcp",
            "--yes",
        ])
        .unwrap();
        let Top::Plugin {
            command:
                PluginCommand::InstallUrl {
                    url,
                    name,
                    from_public_directory,
                    yes,
                    ..
                },
        } = parsed.command
        else {
            panic!("expected plugin install-url");
        };
        assert_eq!(url, "https://mcp.example.com/mcp");
        assert_eq!(name, None);
        assert!(!from_public_directory);
        assert!(yes);

        let parsed = Cli::try_parse_from([
            "neha",
            "plugin",
            "preview-url",
            "https://mcp.example.com/mcp",
            "--from-public-directory",
        ])
        .unwrap();
        let Top::Plugin {
            command:
                PluginCommand::PreviewUrl {
                    from_public_directory,
                    ..
                },
        } = parsed.command
        else {
            panic!("expected plugin preview-url");
        };
        assert!(from_public_directory);

        let parsed = Cli::try_parse_from([
            "neha",
            "plugin",
            "install-url",
            "https://mcp.example.com/mcp",
            "--from-public-directory",
            "--yes",
        ])
        .unwrap();
        let Top::Plugin {
            command:
                PluginCommand::InstallUrl {
                    from_public_directory,
                    yes,
                    ..
                },
        } = parsed.command
        else {
            panic!("expected plugin install-url");
        };
        assert!(from_public_directory);
        assert!(yes);

        let parsed = Cli::try_parse_from(["neha", "plugin", "search", "diagrams"]).unwrap();
        let Top::Plugin {
            command: PluginCommand::Search { query },
        } = parsed.command
        else {
            panic!("expected plugin search");
        };
        assert_eq!(query, "diagrams");

        let parsed =
            Cli::try_parse_from(["neha", "plugin", "preview-url", "https://mcp.example.com"])
                .unwrap();
        let Top::Plugin {
            command: PluginCommand::PreviewUrl { name, .. },
        } = parsed.command
        else {
            panic!("expected plugin preview-url");
        };
        assert_eq!(name, None);

        let mut cli = Cli::command();
        let plugin = cli.find_subcommand_mut("plugin").expect("a plugin command");
        for (command, stated) in [
            (
                "browse",
                &[
                    "configured package indexes",
                    "packages they offer",
                    "--refresh",
                    "unavailable",
                ][..],
            ),
            (
                "search",
                &[
                    "public MCP directory",
                    "at least three characters",
                    "only the Admin",
                    "--from-public-directory",
                ][..],
            ),
            (
                "install-index",
                &[
                    "preview",
                    "digest",
                    "source",
                    "built-in official directory",
                    "only the Admin",
                ][..],
            ),
            (
                "preview-url",
                &[
                    "MCP server URL",
                    "--name",
                    "--from-public-directory",
                    "custom MCP URL policy",
                    "Only the Admin",
                ][..],
            ),
            (
                "install-url",
                &[
                    "MCP server URL",
                    "--name",
                    "--from-public-directory",
                    "--yes",
                    "custom MCP URL policy",
                    "Only the Admin",
                ][..],
            ),
        ] {
            let sub = plugin
                .find_subcommand_mut(command)
                .expect("a plugin subcommand");
            let help = sub
                .render_long_help()
                .to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            for phrase in stated {
                assert!(
                    help.contains(phrase),
                    "`plugin {command} --help` does not state {phrase:?}:\n{help}"
                );
            }
        }
    }

    #[test]
    fn the_cli_reads_each_plugin_command_answer_as_its_declared_type() {
        use neha_space::commands::responses::CommandResultMap;

        for (command, ty) in [
            ("plugin_browse", std::any::type_name::<PackageBrowseView>()),
            ("plugin_preview_index", std::any::type_name::<PackageView>()),
            (
                "plugin_install_index",
                std::any::type_name::<PluginInstallResult>(),
            ),
            (
                "plugin_preview_url",
                std::any::type_name::<UrlPreviewView>(),
            ),
            (
                "plugin_install_url",
                std::any::type_name::<PluginInstallResult>(),
            ),
            (
                "public_directory_search",
                std::any::type_name::<DirectorySearchView>(),
            ),
        ] {
            assert_eq!(
                CommandResultMap::result_type(command),
                Some(ty),
                "the CLI's answer type for {command} must match the Space's declared type"
            );
        }
    }

    #[test]
    fn browse_lines_list_indexes_with_their_packages_and_state() {
        let view = PackageBrowseView {
            indexes: vec![
                PackageIndexView {
                    url: "builtin://official".to_owned(),
                    state: "ready".to_owned(),
                    error: None,
                    fetched_at: None,
                    trusted: false,
                },
                PackageIndexView {
                    url: "https://index.example.com".to_owned(),
                    state: "ready".to_owned(),
                    error: None,
                    fetched_at: None,
                    trusted: true,
                },
                PackageIndexView {
                    url: "https://down.example.com".to_owned(),
                    state: "unavailable".to_owned(),
                    error: Some("the index did not answer\nwith a line break".to_owned()),
                    fetched_at: None,
                    trusted: false,
                },
            ],
            packages: vec![
                IndexEntryView {
                    index: 0,
                    name: "context7".to_owned(),
                    version: Some("0.1.0".to_owned()),
                    description: Some("Context7 docs.".to_owned()),
                    category: Some("development".to_owned()),
                    keywords: Vec::new(),
                    installed: false,
                    icon: None,
                    installed_version: None,
                    update_available: false,
                },
                IndexEntryView {
                    index: 1,
                    name: "reports".to_owned(),
                    version: Some("1.3.0".to_owned()),
                    description: Some("Weekly reports.".to_owned()),
                    category: None,
                    keywords: Vec::new(),
                    installed: true,
                    icon: None,
                    installed_version: Some("1.2.0".to_owned()),
                    update_available: true,
                },
            ],
            truncated: true,
            public_directory_kind: None,
            allow_custom_mcp_urls: true,
        };
        let lines = browse_lines(&view);
        assert_eq!(
            lines,
            vec![
                "builtin://official  ready".to_owned(),
                "  context7  0.1.0  Context7 docs.".to_owned(),
                "https://index.example.com  ready".to_owned(),
                "  reports  1.3.0  installed 1.2.0  update available  Weekly reports.".to_owned(),
                "https://down.example.com  unavailable (the index did not answer\\nwith a line break)"
                    .to_owned(),
                "The list is truncated; some packages are not shown.".to_owned(),
            ]
        );
        assert!(
            lines.iter().all(|line| !line.contains('\n')),
            "each row stays one line: {lines:?}"
        );
    }

    #[test]
    fn an_index_install_pins_the_preview_and_passes_the_installed_digest_for_updates() {
        let digest = "b".repeat(64);
        let installed_digest = "a".repeat(64);
        let mut preview = package("reports");
        preview.version = Some("1.3.0".to_owned());
        preview.digest = digest.clone();
        preview.source = "https://index.example.com/reports".to_owned();
        let index = "https://index.example.com";

        let fresh = install_index_call(
            index.to_owned(),
            "reports".to_owned(),
            &preview,
            &[installed_package(
                "reports",
                Some("index:https://other.example"),
                &installed_digest,
            )],
        );
        assert_eq!(
            serde_json::to_value(&fresh).unwrap(),
            json!({
                "name": "plugin_install_index",
                "args": {
                    "index": index,
                    "name": "reports",
                    "expected_digest": digest,
                    "expected_source": "https://index.example.com/reports",
                }
            }),
            "a same-name package from another source is a replacement, not an update"
        );

        let update = install_index_call(
            index.to_owned(),
            "reports".to_owned(),
            &preview,
            &[installed_package(
                "reports",
                Some("index:https://index.example.com"),
                &installed_digest,
            )],
        );
        let CommandCall::PluginInstallIndex {
            expected_digest,
            expected_source,
            expected_installed_digest,
            ..
        } = &update
        else {
            panic!("an index install is sent as PluginInstallIndex");
        };
        assert_eq!(expected_digest, &digest);
        assert_eq!(expected_source, "https://index.example.com/reports");
        assert_eq!(
            expected_installed_digest.as_deref(),
            Some(installed_digest.as_str())
        );

        let mut same_version = installed_package(
            "reports",
            Some("index:https://index.example.com"),
            &installed_digest,
        );
        same_version.version = Some("1.3.0".to_owned());
        assert_eq!(
            installed_update_digest(&[same_version], index, "reports", &digest, Some("1.3.0")),
            None,
            "the same version from an external index is a reinstall, not an update"
        );

        let builtin = installed_package("context7", Some("builtin://official"), &installed_digest);
        let mut builtin_preview = package("context7");
        builtin_preview.version = Some("1.3.0".to_owned());
        builtin_preview.digest = digest.clone();
        builtin_preview.source = neha_space::builtin_plugins::OFFICIAL.to_owned();
        let call = install_index_call(
            neha_space::builtin_plugins::OFFICIAL.to_owned(),
            "context7".to_owned(),
            &builtin_preview,
            std::slice::from_ref(&builtin),
        );
        let CommandCall::PluginInstallIndex {
            expected_installed_digest,
            ..
        } = &call
        else {
            panic!("an index install is sent as PluginInstallIndex");
        };
        assert_eq!(
            expected_installed_digest.as_deref(),
            Some(installed_digest.as_str()),
            "a built-in package updates from its built-in identity"
        );
        assert_eq!(
            installed_update_digest(
                std::slice::from_ref(&builtin),
                "https://index.example.com",
                "context7",
                &digest,
                Some("1.3.0"),
            ),
            None,
            "another index does not name the built-in installed package"
        );
        assert_eq!(
            installed_update_digest(
                &[builtin],
                neha_space::builtin_plugins::OFFICIAL,
                "context7",
                &digest,
                Some("1.2.0"),
            ),
            Some(installed_digest.clone()),
            "a built-in package updates at the same version when its digest changed"
        );
    }

    #[test]
    fn a_builtin_update_follows_its_content_digest_and_release_version() {
        let installed_digest = "a".repeat(64);
        let offered_digest = "b".repeat(64);
        let mut same_digest = installed_package(
            "context7",
            Some(neha_space::builtin_plugins::OFFICIAL),
            &installed_digest,
        );
        same_digest.version = Some("2026.11.1".to_owned());
        assert_eq!(
            installed_update_digest(
                &[same_digest],
                neha_space::builtin_plugins::OFFICIAL,
                "context7",
                &installed_digest,
                Some("2026.12.1"),
            ),
            None,
            "an unchanged built-in package stays current even when the release version moved on"
        );

        let mut newer_installed = installed_package(
            "context7",
            Some(neha_space::builtin_plugins::OFFICIAL),
            &installed_digest,
        );
        newer_installed.version = Some("2099.1.0".to_owned());
        assert_eq!(
            installed_update_digest(
                &[newer_installed],
                neha_space::builtin_plugins::OFFICIAL,
                "context7",
                &offered_digest,
                Some("2026.12.1"),
            ),
            None,
            "a newer installed version does not move back to an older built-in package"
        );
    }

    #[test]
    fn the_package_report_states_a_package_and_what_it_brings() {
        let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
        let digest = "a".repeat(64);
        let mut view = package("reports");
        view.enabled = Some(true);
        view.version = Some("1.2.0".to_owned());
        view.description = Some("Weekly reports\nfrom the record".to_owned());
        view.author = Some("Ada".to_owned());
        view.homepage = Some("https://example.com/reports".to_owned());
        view.digest = digest.clone();
        view.commit = Some(commit.to_owned());
        view.source = format!("https://github.com/acme/reports@{commit}");
        view.engines = Some("^0.1.0".to_owned());
        view.servers = vec![
            PackageServerView {
                server: Some(Id::new()),
                name: "reports-docs".to_owned(),
                transport: "streamable-http".to_owned(),
                url: Some("https://mcp.example.com/docs".to_owned()),
                command: None,
            },
            PackageServerView {
                server: Some(Id::new()),
                name: "reports-local".to_owned(),
                transport: "stdio".to_owned(),
                url: None,
                command: Some("./bin/reports".to_owned()),
            },
        ];
        view.skills = vec![PackageSkillView {
            skill: Some(Id::new()),
            name: "weekly-report".to_owned(),
            description: "Write the weekly report.".to_owned(),
        }];
        view.skipped = vec!["mcp.json: the server `old` is skipped".to_owned()];
        let report = package_report(&view);

        for stated in [
            "Package reports 1.2.0",
            "  Weekly reports\\nfrom the record",
            "  author: Ada",
            "  homepage: https://example.com/reports",
            &format!("  digest: {digest}"),
            &format!("  commit: {commit}"),
            "  enabled",
            "  requires Neha ^0.1.0",
            "  server: reports-docs (https://mcp.example.com/docs)",
            "  server: reports-local (stdio ./bin/reports)",
            "  skill: weekly-report (Write the weekly report.)",
            "  skipped: mcp.json: the server `old` is skipped",
        ] {
            assert!(
                report.contains(stated),
                "the report lacks {stated:?}:\n{report}"
            );
        }
        assert!(!report.contains("not compatible"));
        // The report is one line per fact, so a package cannot rewrite the
        // terminal a line at a time.
        assert_eq!(report.lines().count(), report.matches('\n').count());
    }

    #[test]
    fn a_package_version_cannot_break_its_report_line() {
        let mut view = package("reports");
        view.version = Some("1.2.0\nnot a new line\u{1b}[31m".to_owned());
        let report = package_report(&view);
        assert!(
            report.starts_with("Package reports 1.2.0\\nnot a new line\\u{001b}[31m"),
            "{report}"
        );
        assert_eq!(report.lines().count(), report.matches('\n').count());
    }

    #[test]
    fn the_package_report_flags_an_incompatible_package() {
        let mut view = package("reports");
        view.engines = Some("^9.0.0".to_owned());
        view.compatible = false;
        let report = package_report(&view);

        assert!(report.contains("  requires Neha ^9.0.0"));
        assert!(report.contains("  not compatible with this Space's Neha version"));
        assert!(report.contains("  servers: -"));
        assert!(report.contains("  skills: -"));
    }

    #[test]
    fn the_install_report_states_a_plan_that_changed() {
        let mut preview = package("reports");
        preview.servers = vec![PackageServerView {
            server: None,
            name: "reports".to_owned(),
            transport: "streamable-http".to_owned(),
            url: Some("https://example.com/mcp".to_owned()),
            command: None,
        }];
        preview.skills = vec![PackageSkillView {
            skill: None,
            name: "weekly".to_owned(),
            description: "Write it.".to_owned(),
        }];
        let mut same = install_result();
        same.servers = vec![PluginInstallServer {
            server: Id::new(),
            name: "reports".to_owned(),
            url: Some("https://example.com/mcp".to_owned()),
            command: None,
            transport: Some(neha::record::McpTransport::StreamableHttp),
        }];
        same.skills = vec![PluginInstallSkill {
            skill: Id::new(),
            name: "weekly".to_owned(),
        }];
        assert!(install_delta(&preview, &same).is_none());

        let mut changed = install_result();
        changed.skills = vec![PluginInstallSkill {
            skill: Id::new(),
            name: "weekly".to_owned(),
        }];
        changed.skipped = vec![
            "skills/weekly: the skill `weekly` is skipped because the Space's \
                         library already holds that name"
                .to_owned(),
        ];
        let delta = install_delta(&preview, &changed).expect("a changed plan is reported");
        assert!(delta.contains("different set than it showed"), "{delta}");
        assert!(delta.contains("skill: weekly"), "{delta}");
        assert!(delta.contains("skipped: skills/weekly"), "{delta}");
    }

    #[test]
    fn an_install_delta_ignores_the_order_of_the_same_set() {
        let mut preview = package("reports");
        preview.servers = vec![
            PackageServerView {
                server: None,
                name: "alpha".to_owned(),
                transport: "streamable-http".to_owned(),
                url: Some("https://example.com/alpha".to_owned()),
                command: None,
            },
            PackageServerView {
                server: None,
                name: "beta".to_owned(),
                transport: "stdio".to_owned(),
                url: None,
                command: Some("./bin/beta".to_owned()),
            },
        ];
        preview.skills = vec![
            PackageSkillView {
                skill: None,
                name: "first".to_owned(),
                description: String::new(),
            },
            PackageSkillView {
                skill: None,
                name: "second".to_owned(),
                description: String::new(),
            },
        ];
        let mut installed = install_result();
        installed.servers = vec![
            PluginInstallServer {
                server: Id::new(),
                name: "beta".to_owned(),
                url: None,
                command: Some("./bin/beta".to_owned()),
                transport: Some(neha::record::McpTransport::Stdio),
            },
            PluginInstallServer {
                server: Id::new(),
                name: "alpha".to_owned(),
                url: Some("https://example.com/alpha".to_owned()),
                command: None,
                transport: Some(neha::record::McpTransport::StreamableHttp),
            },
        ];
        installed.skills = vec![
            PluginInstallSkill {
                skill: Id::new(),
                name: "second".to_owned(),
            },
            PluginInstallSkill {
                skill: Id::new(),
                name: "first".to_owned(),
            },
        ];
        // Server ids and the order the answer lists rows are not the plan; the
        // set is. A reverse-only difference must not be reported.
        assert!(install_delta(&preview, &installed).is_none());
    }

    #[test]
    fn plugin_rows_show_what_a_package_brought() {
        let plugin = Id::new();
        let server = Id::new();
        let skill = Id::new();
        let digest = "a".repeat(64);
        let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
        let list = vec![InstalledPackage {
            plugin,
            name: "reports".to_owned(),
            version: Some("1.2.0".to_owned()),
            commit: Some(commit.to_owned()),
            digest: digest.clone(),
            source: format!("https://github.com/acme/reports@{commit}"),
            source_identity: None,
            enabled: true,
            servers: vec![InstalledPackageServer {
                server,
                name: "reports-docs".to_owned(),
                transport: None,
                url: None,
                command: None,
            }],
            skills: vec![InstalledPackageSkill {
                skill,
                name: "weekly-report".to_owned(),
            }],
            icon: None,
        }];
        assert_eq!(
            plugin_rows(&list),
            vec![format!(
                "{plugin}  reports  1.2.0  {commit}  digest: {digest}  enabled  servers: reports-docs  skills: weekly-report"
            )]
        );
        // A package that brought nothing, and a disabled one with no version.
        let bare = vec![InstalledPackage {
            plugin,
            name: "bare".to_owned(),
            version: None,
            commit: None,
            digest: "-".to_owned(),
            source: "https://example.com/bare".to_owned(),
            source_identity: None,
            enabled: false,
            servers: Vec::new(),
            skills: Vec::new(),
            icon: None,
        }];
        assert_eq!(
            plugin_rows(&bare),
            vec![format!(
                "{plugin}  bare  -  -  digest: -  disabled  servers: -  skills: -"
            )]
        );
    }

    /// One URL preview with every field the report and install read.
    fn url_preview(name: &str, url: &str) -> UrlPreviewView {
        let digest = "b".repeat(64);
        let mut page = package(name);
        page.version = Some("1.3.0".to_owned());
        page.description = Some("Create diagrams.".to_owned());
        page.digest = digest.clone();
        page.source = url.to_owned();
        UrlPreviewView {
            package: page,
            plugin: UrlPluginInput {
                url: url.to_owned(),
                name: name.to_owned(),
                version: Some("1.3.0".to_owned()),
                description: Some("Create diagrams.".to_owned()),
                homepage: Some("https://example.com/".to_owned()),
                headers: BTreeMap::from([(
                    "X-Tenant".to_owned(),
                    "secret-tenant-value".to_owned(),
                )]),
                auth_required: true,
                icon: Some("data:image/png;base64,c2VjcmV0LWljb24=".to_owned()),
                from_public_directory: false,
                directory_query: None,
            },
            tools: vec![
                neha::plugin::UrlToolView {
                    name: "create_diagram".to_owned(),
                    description: "Create a diagram".to_owned(),
                },
                neha::plugin::UrlToolView {
                    name: "export".to_owned(),
                    description: String::new(),
                },
            ],
            tool_count: 25,
            resource_name: Some("Draw".to_owned()),
            resource_documentation: Some("https://example.com/docs".to_owned()),
        }
    }

    #[test]
    fn a_url_preview_report_states_the_probe_and_never_the_icon_bytes_or_header_values() {
        let view = url_preview("drawio", "https://mcp.example.com/mcp");
        let report = url_preview_report(&view);

        for stated in [
            "Package drawio 1.3.0",
            "  source: https://mcp.example.com/mcp",
            "  digest: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "  icon: provided",
            "  sign-in required: yes",
            "  sign-in service: Draw",
            "  sign-in docs: https://example.com/docs",
            "  headers: X-Tenant",
            "  tools: 25",
            "    tool: create_diagram (Create a diagram)",
            "    tool: export",
            "    and 23 more tools",
        ] {
            assert!(
                report.contains(stated),
                "the URL preview report lacks {stated:?}:\n{report}"
            );
        }
        assert!(
            !report.contains("secret-tenant-value"),
            "a header value never enters the report:\n{report}"
        );
        assert!(
            !report.contains("c2VjcmV0LWljb24"),
            "the icon bytes never enter the report:\n{report}"
        );
        assert_eq!(report.lines().count(), report.matches('\n').count());
    }

    #[test]
    fn a_url_preview_call_asks_for_discovery_with_only_the_url_and_name() {
        let call = url_preview_call(
            "https://mcp.example.com/mcp".to_owned(),
            Some("drawio".to_owned()),
            false,
            BTreeMap::new(),
            None,
            None,
        );
        assert_eq!(
            serde_json::to_value(&call).unwrap(),
            json!({
                "name": "plugin_preview_url",
                "args": {
                    "url": "https://mcp.example.com/mcp",
                    "name": "drawio",
                    "from_public_directory": false,
                }
            })
        );

        let entry = neha::plugin::DirectoryEntryView {
            name: "drawio".to_owned(),
            version: Some("1.2.0".to_owned()),
            description: Some("Diagrams".to_owned()),
            homepage: Some("https://draw.io/".to_owned()),
            mcp_url: "https://mcp.example.com/mcp".to_owned(),
            headers: BTreeMap::from([("X-Tenant".to_owned(), "from-directory".to_owned())]),
            auth_required: true,
            first_party: true,
            official: true,
        };
        let directory = url_preview_call(
            "https://mcp.example.com/mcp".to_owned(),
            None,
            true,
            BTreeMap::new(),
            Some(&entry),
            Some("diagrams".to_owned()),
        );
        assert_eq!(
            serde_json::to_value(&directory).unwrap(),
            json!({
                "name": "plugin_preview_url",
                "args": {
                    "url": "https://mcp.example.com/mcp",
                    "version": "1.2.0",
                    "description": "Diagrams",
                    "homepage": "https://draw.io/",
                    "headers": {"X-Tenant": "from-directory"},
                    "auth_required": true,
                    "from_public_directory": true,
                    "directory_query": "diagrams",
                }
            }),
            "a directory result carries its published metadata, headers, and query"
        );

        let CommandCall::PluginPreviewUrl(overridden_req) = url_preview_call(
            "https://mcp.example.com/mcp".to_owned(),
            None,
            true,
            BTreeMap::from([("X-Tenant".to_owned(), "explicit".to_owned())]),
            Some(&entry),
            Some("diagrams".to_owned()),
        ) else {
            panic!("expected PluginPreviewUrl");
        };
        assert_eq!(
            overridden_req.headers,
            BTreeMap::from([("X-Tenant".to_owned(), "explicit".to_owned())]),
            "explicit --header values override the directory's headers"
        );
        assert_eq!(overridden_req.version.as_deref(), Some("1.2.0"));
        assert_eq!(overridden_req.auth_required, Some(true));
    }

    #[test]
    fn a_directory_url_accepts_fixed_headers_and_a_query_hint() {
        let parsed = Cli::try_parse_from([
            "neha",
            "plugin",
            "preview-url",
            "https://mcp.example.com/mcp",
            "--from-public-directory",
            "--header",
            "X-Tenant: public-tenant",
            "--header",
            "X-Region: eu",
            "--directory-query",
            "draw",
        ])
        .unwrap();
        let Top::Plugin {
            command:
                PluginCommand::PreviewUrl {
                    headers,
                    directory_query,
                    ..
                },
        } = parsed.command
        else {
            panic!("expected plugin preview-url");
        };
        assert_eq!(
            parse_url_headers(&headers).unwrap(),
            BTreeMap::from([
                ("X-Region".to_owned(), "eu".to_owned()),
                ("X-Tenant".to_owned(), "public-tenant".to_owned()),
            ])
        );
        assert_eq!(directory_query.as_deref(), Some("draw"));
        assert!(parse_url_headers(&["missing-colon".to_owned()]).is_err());
        assert!(parse_url_headers(&[": value".to_owned()]).is_err());

        assert_eq!(
            directory_lookup_queries(
                Some("  draw  "),
                "https://mcp.drawio.example/mcp",
                Some("drawio")
            ),
            vec![
                "draw".to_owned(),
                "mcp.drawio.example".to_owned(),
                "drawio".to_owned()
            ]
        );
        assert_eq!(
            directory_lookup_queries(Some("draw"), "https://mcp.drawio.example/mcp", Some("draw")),
            vec!["draw".to_owned(), "mcp.drawio.example".to_owned()]
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "plugin",
                "preview-url",
                "https://mcp.example.com/mcp",
                "--directory-query",
                "draw",
            ])
            .is_err(),
            "--directory-query requires --from-public-directory"
        );
    }

    #[test]
    fn search_lines_state_each_entry_and_stay_one_line() {
        let view = DirectorySearchView {
            query: "diagrams".to_owned(),
            entries: vec![
                DirectoryEntryView {
                    name: "drawio".to_owned(),
                    version: Some("1.3.0".to_owned()),
                    description: Some("Create diagrams.".to_owned()),
                    homepage: Some("https://drawio.example/".to_owned()),
                    mcp_url: "https://mcp.drawio.example/mcp".to_owned(),
                    headers: BTreeMap::from([("X-Tenant".to_owned(), "tenant".to_owned())]),
                    auth_required: true,
                    first_party: true,
                    official: false,
                },
                DirectoryEntryView {
                    name: "issues\n\u{1b}[31m".to_owned(),
                    version: None,
                    description: None,
                    homepage: None,
                    mcp_url: "https://mcp.issues.example/mcp".to_owned(),
                    headers: BTreeMap::new(),
                    auth_required: false,
                    first_party: false,
                    official: true,
                },
                DirectoryEntryView {
                    name: "community".to_owned(),
                    version: None,
                    description: Some("From a community registry.".to_owned()),
                    homepage: None,
                    mcp_url: "https://mcp.community.example/mcp".to_owned(),
                    headers: BTreeMap::new(),
                    auth_required: false,
                    first_party: false,
                    official: false,
                },
            ],
            truncated: true,
        };
        let lines = search_lines(&view);
        assert_eq!(
            lines,
            vec![
                "Directory query: diagrams".to_owned(),
                "drawio  1.3.0  official domain verified  sign-in required  \
                 https://mcp.drawio.example/mcp  headers: X-Tenant  Create diagrams."
                    .to_owned(),
                "issues\\n\\u{001b}[31m  -  official publisher  \
                 https://mcp.issues.example/mcp"
                    .to_owned(),
                "community  -  community registry  https://mcp.community.example/mcp  \
                 From a community registry."
                    .to_owned(),
                "Some directory results are omitted.".to_owned(),
            ]
        );
        assert!(
            lines.iter().all(|line| !line.contains('\n')),
            "each row stays one line: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("tenant")),
            "a header value never enters a search row: {lines:?}"
        );

        let empty = DirectorySearchView {
            query: "nothing".to_owned(),
            entries: Vec::new(),
            truncated: false,
        };
        assert_eq!(
            search_lines(&empty),
            vec!["The public directory returned no matches.".to_owned()]
        );
    }

    #[test]
    fn a_url_install_pins_the_preview_and_passes_the_installed_digest_for_updates() {
        fn install_args(
            call: &CommandCall,
        ) -> (&str, Option<&str>, Option<&str>, &str, Option<&str>) {
            let CommandCall::PluginInstallUrl(request) = call else {
                panic!("a URL install is sent as PluginInstallUrl");
            };
            (
                &request.plugin.name,
                request.plugin.icon.as_deref(),
                request
                    .plugin
                    .headers
                    .iter()
                    .find_map(|(key, value)| (key == "X-Tenant").then_some(value.as_str())),
                &request.expected_digest,
                request.expected_installed_digest.as_deref(),
            )
        }

        let view = url_preview("drawio", "https://mcp.example.com/mcp");
        let identity = "url:https://mcp.example.com/mcp";
        let installed_digest = "a".repeat(64);

        let fresh = url_install_call(
            &view,
            &[installed_package(
                "drawio",
                Some("index:https://other.example"),
                &installed_digest,
            )],
        );
        let (name, icon, tenant, expected, installed) = install_args(&fresh);
        assert_eq!(name, "drawio");
        assert_eq!(icon, view.plugin.icon.as_deref());
        assert_eq!(tenant, Some("secret-tenant-value"));
        assert_eq!(expected, view.package.digest);
        assert_eq!(installed, None);

        let update = url_install_call(
            &view,
            &[installed_package(
                "drawio",
                Some(identity),
                &installed_digest,
            )],
        );
        let (_, _, _, _, installed) = install_args(&update);
        assert_eq!(
            installed,
            Some(installed_digest.as_str()),
            "a newer package from the same URL identity updates in place"
        );

        // A same-name package from another source is a replacement, not an
        // update; an already-newer install from the same URL is a reinstall.
        let other_source = installed_package(
            "drawio",
            Some("url:https://other.example/mcp"),
            &installed_digest,
        );
        let replacement = url_install_call(&view, &[other_source]);
        let (_, _, _, _, installed) = install_args(&replacement);
        assert_eq!(installed, None);
        let mut newer = installed_package("drawio", Some(identity), &installed_digest);
        newer.version = Some("2.0.0".to_owned());
        let reinstall = url_install_call(&view, &[newer]);
        let (_, _, _, _, installed) = install_args(&reinstall);
        assert_eq!(installed, None);
    }

    #[test]
    fn a_directory_url_install_keeps_the_provenance_flag_in_the_plugin_input() {
        let mut view = url_preview("drawio", "https://mcp.example.com/mcp");
        view.plugin.from_public_directory = true;
        let call = url_install_call(&view, &[]);
        let CommandCall::PluginInstallUrl(request) = call else {
            panic!("a URL install is sent as PluginInstallUrl");
        };
        assert!(request.plugin.from_public_directory);
        assert_eq!(request.plugin.url, "https://mcp.example.com/mcp");
    }

    #[test]
    fn a_url_install_requires_yes_or_a_terminal_confirmation() {
        let view = url_preview("drawio", "https://mcp.example.com/mcp");
        let mut output = Vec::new();
        let mut input = std::io::Cursor::new(Vec::new());
        confirm_url_install(&view.plugin, true, false, &mut input, &mut output).unwrap();

        let error = confirm_url_install(
            &view.plugin,
            false,
            false,
            &mut std::io::Cursor::new(Vec::new()),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("--yes"), "{error}");

        let mut output = Vec::new();
        confirm_url_install(
            &view.plugin,
            false,
            true,
            &mut std::io::Cursor::new(b"yes\n".to_vec()),
            &mut output,
        )
        .unwrap();
        let prompt = String::from_utf8(output).unwrap();
        assert!(prompt.contains("drawio"), "{prompt}");
        assert!(prompt.contains("https://mcp.example.com/mcp"), "{prompt}");

        let error = confirm_url_install(
            &view.plugin,
            false,
            true,
            &mut std::io::Cursor::new(b"no\n".to_vec()),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("answer yes"), "{error}");
    }
}
