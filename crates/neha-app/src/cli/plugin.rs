//! The `neha plugin` command family.

use anyhow::Result;
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    InstalledPackage, PluginEnabledResult, PluginInstallResult, PluginRemoveResult,
};
use neha_space::plugins::{PackageServerView, PackageView};

use super::{CleanupStyle, escape_text, print_cleanup};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum PluginCommand {
    /// Install a package from a source the Admin allows.
    ///
    /// A repository source is <url>@<40-or-64-hex-commit>: the commit is the
    /// 40- or 64-character lowercase hexadecimal object id of the commit to
    /// read, and a branch or tag is not a commit. A directory source is a
    /// plain path to a directory that holds plugin.json, read where it is; it
    /// is supported only on Linux, and on any other platform, install from a
    /// repository.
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
    },
    /// List the installed packages and what they brought.
    List,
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
        PluginCommand::Show { target } => {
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
            print!("{}", package_report(&result));
        }
        PluginCommand::List => {
            let list: Vec<InstalledPackage> =
                client::command_typed(&credential, CommandCall::PluginList).await?;
            for row in plugin_rows(&list) {
                println!("{row}");
            }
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

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;
    use neha::id::Id;
    use neha_space::commands::responses::{
        InstalledPackage, InstalledPackageServer, InstalledPackageSkill, PluginInstallResult,
        PluginInstallServer, PluginInstallSkill,
    };
    use neha_space::plugins::{PackageServerView, PackageSkillView, PackageView};

    use super::super::Cli;
    use super::{install_delta, package_report, plugin_rows};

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
        }];
        assert_eq!(
            plugin_rows(&bare),
            vec![format!(
                "{plugin}  bare  -  -  digest: -  disabled  servers: -  skills: -"
            )]
        );
    }
}
