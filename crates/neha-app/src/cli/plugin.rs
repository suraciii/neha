//! The `neha plugin` command family.

use anyhow::{Context as _, Result};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use serde_json::Value;

use super::{CleanupStyle, escape_text, id_of, mcp_reach_label, print_cleanup};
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
            let preview = client::command(
                &credential,
                CommandCall::PluginPreview {
                    source: source.clone(),
                },
            )
            .await?;
            let digest = preview["digest"].as_str().unwrap_or_default().to_owned();
            println!("Will install:");
            print!("{}", package_report(&preview));
            let result = client::command(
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
                id_of(&result, "plugin")?,
                result["name"].as_str().unwrap_or_default(),
                result["version"]
                    .as_str()
                    .map_or_else(String::new, |version| format!(" {version}"))
            );
            print_cleanup(&result, CleanupStyle::Detail);
        }
        PluginCommand::Show { target } => {
            // A target with a path shape is a source, so a directory whose name
            // is identifier-shaped can still be read with `./`.
            let is_source = target.contains(['/', '\\'])
                || target.starts_with('.')
                || target.parse::<Id>().is_err();
            let result = if is_source {
                client::command(&credential, CommandCall::PluginPreview { source: target }).await?
            } else {
                let plugin = target
                    .parse::<Id>()
                    .map_err(|_| anyhow::anyhow!("a package identifier"))?;
                client::command(&credential, CommandCall::PluginDetail { plugin }).await?
            };
            print!("{}", package_report(&result));
        }
        PluginCommand::List => {
            let list = client::command(&credential, CommandCall::PluginList).await?;
            for row in plugin_rows(&list)? {
                println!("{row}");
            }
        }
        PluginCommand::Remove { plugin } => {
            let result = client::command(&credential, CommandCall::PluginRemove { plugin }).await?;
            println!(
                "Removed package {}.",
                result["name"].as_str().unwrap_or_default()
            );
            print_cleanup(&result, CleanupStyle::Retry);
        }
        PluginCommand::Enable { plugin } | PluginCommand::Disable { plugin } => {
            let enabled = matches!(command, PluginCommand::Enable { .. });
            let call = if enabled {
                CommandCall::PluginEnable { plugin }
            } else {
                CommandCall::PluginDisable { plugin }
            };
            let result = client::command(&credential, call).await?;
            println!(
                "Package {plugin} is {}.",
                if enabled { "enabled" } else { "disabled" }
            );
            print_cleanup(&result, CleanupStyle::Retry);
        }
    }

    Ok(())
}

/// States one package the way `plugin show` reports it.
///
/// The Space's answer is the source of truth: the same fields are shown for an
/// installed package and for a source the install would read, so a reader
/// compares them without learning two shapes.
fn package_report(view: &Value) -> String {
    use std::fmt::Write as _;

    let text = |field: &str| view[field].as_str().map(escape_text);
    let mut out = String::new();
    let name = text("name").unwrap_or_default();
    match text("version") {
        Some(version) => writeln!(out, "Package {name} {version}").unwrap(),
        None => writeln!(out, "Package {name}").unwrap(),
    }
    if let Some(description) = text("description") {
        writeln!(out, "  {description}").unwrap();
    }
    if let Some(author) = text("author") {
        writeln!(out, "  author: {author}").unwrap();
    }
    if let Some(homepage) = text("homepage") {
        writeln!(out, "  homepage: {homepage}").unwrap();
    }
    writeln!(out, "  source: {}", text("source").unwrap_or_default()).unwrap();
    if let Some(commit) = text("commit") {
        writeln!(out, "  commit: {commit}").unwrap();
    }
    writeln!(out, "  digest: {}", text("digest").unwrap_or_default()).unwrap();
    if let Some(enabled) = view["enabled"].as_bool() {
        writeln!(out, "  {}", if enabled { "enabled" } else { "disabled" }).unwrap();
    }
    if let Some(engines) = text("engines") {
        writeln!(out, "  requires Neha {engines}").unwrap();
        if view["compatible"].as_bool() == Some(false) {
            writeln!(out, "  not compatible with this Space's Neha version").unwrap();
        }
    }
    let servers = view["servers"]
        .as_array()
        .map_or(&[][..], std::vec::Vec::as_slice);
    if servers.is_empty() {
        writeln!(out, "  servers: -").unwrap();
    }
    for server in servers {
        // A server row carries its transport's fields: an HTTP server's
        // address, or a stdio server's command.
        writeln!(
            out,
            "  server: {} ({})",
            server["name"].as_str().map(escape_text).unwrap_or_default(),
            mcp_reach_label(server)
        )
        .unwrap();
    }
    let skills = view["skills"]
        .as_array()
        .map_or(&[][..], std::vec::Vec::as_slice);
    if skills.is_empty() {
        writeln!(out, "  skills: -").unwrap();
    }
    for skill in skills {
        let name = skill["name"].as_str().map(escape_text).unwrap_or_default();
        match skill["description"].as_str() {
            Some(description) if !description.is_empty() => {
                writeln!(out, "  skill: {name} ({})", escape_text(description)).unwrap();
            }
            _ => writeln!(out, "  skill: {name}").unwrap(),
        }
    }
    for skipped in view["skipped"]
        .as_array()
        .map_or(&[][..], std::vec::Vec::as_slice)
    {
        writeln!(
            out,
            "  skipped: {}",
            skipped.as_str().map(escape_text).unwrap_or_default()
        )
        .unwrap();
    }

    out
}

/// Returns what an install brought that the preview did not show.
///
/// A preview plans against the state it read. The install plans again under the
/// library lock, so another client's change can make the accepted servers,
/// skills, or skipped parts differ. The answer states the difference rather
/// than leaving the earlier report as the last word.
fn install_delta(preview: &Value, result: &Value) -> Option<String> {
    let names = |value: &Value| -> Vec<String> {
        value["servers"]
            .as_array()
            .map(|rows| {
                let mut names: Vec<String> = rows
                    .iter()
                    .map(|row| {
                        format!(
                            "{}\u{0}{}\u{0}{}",
                            row["name"].as_str().unwrap_or_default(),
                            row["transport"].as_str().unwrap_or_default(),
                            row["url"]
                                .as_str()
                                .or(row["command"].as_str())
                                .unwrap_or_default()
                        )
                    })
                    .collect();
                names.sort();
                names
            })
            .unwrap_or_default()
    };
    let skills = |value: &Value| -> Vec<String> {
        value["skills"]
            .as_array()
            .map(|rows| {
                let mut names: Vec<String> = rows
                    .iter()
                    .map(|row| row["name"].as_str().unwrap_or_default().to_owned())
                    .collect();
                names.sort();
                names
            })
            .unwrap_or_default()
    };
    let skipped = |value: &Value| -> Vec<String> {
        value["skipped"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| row.as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let same = names(preview) == names(result)
        && skills(preview) == skills(result)
        && skipped(preview) == skipped(result);
    if same {
        return None;
    }
    let mut text = String::from("The install brought a different set than it showed:\n");
    for row in result["servers"].as_array().into_iter().flatten() {
        text.push_str(&format!("  server: {}\n", mcp_reach_label(row)));
    }
    for row in result["skills"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "  skill: {}\n",
            row["name"].as_str().unwrap_or_default()
        ));
    }
    for line in skipped(result) {
        text.push_str(&format!("  skipped: {line}\n"));
    }

    Some(text)
}

/// One row per package: package, name, version, commit, digest, enabled, and
/// what it brought.
fn plugin_rows(list: &Value) -> Result<Vec<String>> {
    list.as_array()
        .context("no packages in the answer")?
        .iter()
        .map(|row| {
            let names = |field: &str, key: &str| -> String {
                let names: Vec<&str> = row[field]
                    .as_array()
                    .map_or(&[][..], std::vec::Vec::as_slice)
                    .iter()
                    .filter_map(|entry| entry[key].as_str())
                    .collect();
                if names.is_empty() {
                    "-".to_owned()
                } else {
                    names.join(", ")
                }
            };
            Ok(format!(
                "{}  {}  {}  {}  digest: {}  {}  servers: {}  skills: {}",
                id_of(row, "plugin")?,
                row["name"].as_str().unwrap_or_default(),
                row["version"].as_str().unwrap_or("-"),
                row["commit"].as_str().unwrap_or("-"),
                row["digest"].as_str().unwrap_or("-"),
                if row["enabled"].as_bool().unwrap_or(false) {
                    "enabled"
                } else {
                    "disabled"
                },
                names("servers", "name"),
                names("skills", "name")
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;
    use neha::id::Id;
    use serde_json::json;

    use super::super::Cli;
    use super::{install_delta, package_report, plugin_rows};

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
        let report = package_report(&json!({
            "plugin": Id::new(),
            "enabled": true,
            "name": "reports",
            "version": "1.2.0",
            "description": "Weekly reports\nfrom the record",
            "author": "Ada",
            "homepage": "https://example.com/reports",
            "digest": digest,
            "commit": commit,
            "source": format!("https://github.com/acme/reports@{commit}"),
            "engines": "^0.1.0",
            "compatible": true,
            "icon": null,
            "preview": null,
            "servers": [
                {"server": Id::new(), "name": "reports-docs", "transport": "streamable-http",
                 "url": "https://mcp.example.com/docs", "command": null},
                {"server": Id::new(), "name": "reports-local", "transport": "stdio",
                 "url": null, "command": "./bin/reports"},
            ],
            "skills": [{"skill": Id::new(), "name": "weekly-report",
                        "description": "Write the weekly report."}],
            "skipped": ["mcp.json: the server `old` is skipped"],
        }));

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
    fn the_package_report_flags_an_incompatible_package() {
        let report = package_report(&json!({
            "name": "reports",
            "source": "https://example.com/reports",
            "digest": "a".repeat(64),
            "engines": "^9.0.0",
            "compatible": false,
            "servers": [],
            "skills": [],
            "skipped": [],
        }));

        assert!(report.contains("  requires Neha ^9.0.0"));
        assert!(report.contains("  not compatible with this Space's Neha version"));
        assert!(report.contains("  servers: -"));
        assert!(report.contains("  skills: -"));
    }

    #[test]
    fn the_install_report_states_a_plan_that_changed() {
        let preview = json!({
            "servers": [{"name": "reports", "transport": "streamable-http",
                         "url": "https://example.com/mcp"}],
            "skills": [{"name": "weekly", "description": "Write it."}],
            "skipped": [],
        });
        let same = json!({
            "servers": [{"server": "a", "name": "reports", "transport": "streamable-http",
                         "url": "https://example.com/mcp"}],
            "skills": [{"skill": "b", "name": "weekly"}],
            "skipped": [],
        });
        assert!(install_delta(&preview, &same).is_none());

        let changed = json!({
            "servers": [],
            "skills": [{"skill": "b", "name": "weekly"}],
            "skipped": ["skills/weekly: the skill `weekly` is skipped because the Space's \
                         library already holds that name"],
        });
        let delta = install_delta(&preview, &changed).expect("a changed plan is reported");
        assert!(delta.contains("different set than it showed"), "{delta}");
        assert!(delta.contains("skill: weekly"), "{delta}");
        assert!(delta.contains("skipped: skills/weekly"), "{delta}");
    }

    #[test]
    fn plugin_rows_show_what_a_package_brought() {
        let plugin = Id::new();
        let server = Id::new();
        let skill = Id::new();
        let digest = "a".repeat(64);
        let commit = "3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b";
        let list = json!([{
            "plugin": plugin,
            "name": "reports",
            "version": "1.2.0",
            "digest": digest,
            "commit": commit,
            "source": format!("https://github.com/acme/reports@{commit}"),
            "enabled": true,
            "servers": [{"server": server, "name": "reports-docs"}],
            "skills": [{"skill": skill, "name": "weekly-report"}],
        }]);
        assert_eq!(
            plugin_rows(&list).unwrap(),
            vec![format!(
                "{plugin}  reports  1.2.0  {commit}  digest: {digest}  enabled  servers: reports-docs  skills: weekly-report"
            )]
        );
        // A package that brought nothing, and a disabled one with no version.
        let bare = json!([{
            "plugin": plugin,
            "name": "bare",
            "enabled": false,
            "servers": [],
            "skills": [],
        }]);
        assert_eq!(
            plugin_rows(&bare).unwrap(),
            vec![format!(
                "{plugin}  bare  -  -  digest: -  disabled  servers: -  skills: -"
            )]
        );
        assert!(plugin_rows(&json!({})).is_err());
    }
}
