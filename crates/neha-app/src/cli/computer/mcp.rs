//! `neha computer mcp ...`: the machine owner's local Computer MCP servers.
//!
//! This command family reads and writes `<computer_home>/mcp.json` on this
//! machine only. Nothing here talks to a Space: the Space can list and call
//! these servers over the Computer channel, never change them. Environment
//! entries are edited directly in the private configuration file rather than
//! passed as flags, so a credential never enters shell history or a process
//! list.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, bail};
use clap::Subcommand;

use neha_computer::local::mcp::{self, McpHost, ServerConfig};

/// The Computer MCP subcommands.
#[derive(Subcommand)]
pub(crate) enum McpCommand {
    /// List this machine's configured Computer MCP servers.
    List,
    /// Add one server to this machine's mcp.json.
    Add {
        /// The server name (letters, digits, '-', '_', '.'; starts alphanumeric).
        name: String,
        /// The executable to start for this server.
        #[arg(long, value_name = "COMMAND")]
        command: String,
        /// One argument passed to the command; repeat --args for each one.
        /// A value may start with `-` (for example `--args -y`).
        #[arg(
            long = "args",
            visible_alias = "arg",
            value_name = "ARG",
            action = clap::ArgAction::Append,
            allow_hyphen_values = true
        )]
        args: Vec<String>,
        /// Working directory to start the server in; a relative path resolves
        /// against this machine's Computer home.
        #[arg(long, value_name = "PATH")]
        cwd: Option<String>,
        /// Stop an idle server after this many seconds (default 900).
        #[arg(long, value_name = "SECONDS")]
        idle_timeout_secs: Option<u64>,
    },
    /// Remove one server from this machine's mcp.json.
    Remove {
        /// The server's configured name.
        name: String,
    },
    /// Start one configured server and verify its handshake and tool list.
    Test {
        /// The server's configured name.
        name: String,
    },
}

pub(super) async fn run(command: McpCommand) -> Result<()> {
    let directory = neha_computer::daemon::config_directory()?;
    match command {
        McpCommand::List => {
            print!("{}", list_text(&directory)?);
            Ok(())
        }
        McpCommand::Add {
            name,
            command,
            args,
            cwd,
            idle_timeout_secs,
        } => {
            add(
                &directory,
                &name,
                ServerConfig {
                    command,
                    args,
                    env: BTreeMap::new(),
                    cwd,
                    idle_timeout_secs,
                },
            )?;
            println!(
                "Added Computer MCP server {name:?} to {}.",
                mcp::config_path(&directory).display()
            );
            println!(
                "Put any environment entries for it directly in that file; a credential does not belong on a command line."
            );
            Ok(())
        }
        McpCommand::Remove { name } => {
            mcp::remove_server(&directory, &name).map_err(anyhow::Error::msg)?;
            println!("Removed Computer MCP server {name:?}.");
            Ok(())
        }
        McpCommand::Test { name } => test(&directory, &name).await,
    }
}

fn list_text(directory: &Path) -> Result<String> {
    let config = mcp::load_config(directory).map_err(anyhow::Error::msg)?;
    let path = mcp::config_path(directory);
    if config.servers.is_empty() {
        return Ok(format!(
            "No Computer MCP servers are configured in {}.\n",
            path.display()
        ));
    }
    let mut out = String::new();
    for (name, server) in &config.servers {
        out.push_str(&format!(
            "{name}\tconfigured\tcommand={}\targs={}\tenv={}\tidle_timeout_secs={}\tcwd={}\n",
            server.command,
            server.args.len(),
            server.env.len(),
            server
                .idle_timeout_secs
                .unwrap_or(mcp::DEFAULT_IDLE_TIMEOUT_SECS),
            server.cwd.as_deref().unwrap_or("."),
        ));
    }
    Ok(out)
}

fn add(directory: &Path, name: &str, server: ServerConfig) -> Result<()> {
    mcp::add_server(directory, name, server).map_err(anyhow::Error::msg)
}

async fn test(directory: &Path, name: &str) -> Result<()> {
    let config = mcp::load_config(directory).map_err(anyhow::Error::msg)?;
    if !config.servers.contains_key(name) {
        bail!(
            "no Computer MCP server named {name:?} is configured in {}",
            mcp::config_path(directory).display()
        );
    }
    let host = McpHost::from_config(directory, config);
    let tools = match host.list_tools(name).await {
        Ok(tools) => tools,
        Err(error) => {
            host.shutdown().await;
            bail!("{error}");
        }
    };
    host.shutdown().await;
    let plural = if tools.len() == 1 { "" } else { "s" };
    println!("{name}: connected ({} tool{plural}).", tools.len());
    for tool in tools {
        println!("  - {}", tool.name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_accept_hyphen_values_without_swallowing_later_options() {
        use crate::cli::{Cli, Top};
        use clap::Parser as _;

        match Cli::try_parse_from([
            "neha",
            "computer",
            "mcp",
            "add",
            "chrome-devtools",
            "--command",
            "/opt/homebrew/bin/npx",
            "--args",
            "-y",
            "--args",
            "chrome-devtools-mcp@latest",
            "--idle-timeout-secs",
            "900",
        ])
        .expect("a hyphen-prefixed npx argument parses")
        .command
        {
            Top::Computer {
                command:
                    super::super::ComputerCommand::Mcp {
                        command:
                            McpCommand::Add {
                                name,
                                command,
                                args,
                                idle_timeout_secs,
                                ..
                            },
                    },
            } => {
                assert_eq!(name, "chrome-devtools");
                assert_eq!(command, "/opt/homebrew/bin/npx");
                assert_eq!(args, ["-y", "chrome-devtools-mcp@latest"]);
                assert_eq!(idle_timeout_secs, Some(900));
            }
            _ => panic!("computer mcp add did not parse"),
        }
    }

    #[test]
    fn add_list_and_remove_edit_only_the_private_config() {
        let directory = tempfile::tempdir().unwrap();
        let empty = list_text(directory.path()).unwrap();
        assert!(empty.contains("No Computer MCP servers"), "{empty}");
        add(
            directory.path(),
            "playwright",
            ServerConfig {
                command: "npx".to_owned(),
                args: vec!["@playwright/mcp@latest".to_owned(), "--headless".to_owned()],
                env: BTreeMap::from([("TOKEN".to_owned(), "local-secret-value".to_owned())]),
                cwd: None,
                idle_timeout_secs: Some(300),
            },
        )
        .unwrap();
        let listed = list_text(directory.path()).unwrap();
        assert!(listed.contains("playwright\tconfigured"), "{listed}");
        assert!(listed.contains("command=npx"), "{listed}");
        assert!(listed.contains("args=2"), "{listed}");
        assert!(listed.contains("env=1"), "{listed}");
        assert!(listed.contains("idle_timeout_secs=300"), "{listed}");
        assert!(
            !listed.contains("local-secret-value"),
            "an env value never enters list output: {listed}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(mcp::config_path(directory.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A duplicate add is refused; remove works once.
        assert!(
            add(
                directory.path(),
                "playwright",
                ServerConfig {
                    command: "npx".to_owned(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    cwd: None,
                    idle_timeout_secs: None,
                }
            )
            .is_err()
        );
        mcp::remove_server(directory.path(), "playwright").unwrap();
        assert!(
            list_text(directory.path())
                .unwrap()
                .contains("No Computer MCP")
        );
        assert!(mcp::remove_server(directory.path(), "playwright").is_err());
    }

    #[test]
    fn invalid_inputs_are_refused_without_writing_the_config() {
        let directory = tempfile::tempdir().unwrap();
        let base = |command: &str| ServerConfig {
            command: command.to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            idle_timeout_secs: None,
        };
        assert!(add(directory.path(), "has space", base("true")).is_err());
        assert!(add(directory.path(), "ok", base("")).is_err());
        let mut slow = base("true");
        slow.idle_timeout_secs = Some(0);
        assert!(add(directory.path(), "ok", slow).is_err());
        assert!(
            list_text(directory.path())
                .unwrap()
                .contains("No Computer MCP")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_starts_the_configured_server_and_lists_its_tools() {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("fake.py");
        std::fs::write(
            &script,
            r#"import json, sys
step = 0
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    if step == 0:
        print(json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
        step = 1
    elif step == 1:
        step = 2
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": 2, "result": {"tools": [{"name": "ping_check", "description": "Checks.", "inputSchema": {"type": "object"}}]}}), flush=True)
        break
"#,
        )
        .unwrap();
        add(
            directory.path(),
            "fake",
            ServerConfig {
                command: "python3".to_owned(),
                args: vec![script.to_string_lossy().into_owned()],
                env: BTreeMap::new(),
                cwd: None,
                idle_timeout_secs: Some(60),
            },
        )
        .unwrap();
        test(directory.path(), "fake").await.unwrap();
        assert!(test(directory.path(), "missing").await.is_err());
    }
}
