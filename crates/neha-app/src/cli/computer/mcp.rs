//! `neha computer mcp ...`: the machine owner's local Computer MCP servers.
//!
//! By default this command family reads and writes `<computer_home>/mcp.json`
//! on this machine without contacting a Space; `test --computer <COMPUTER>`
//! sends `computer_mcp_test` through the signed-in Space to test a saved server
//! on an online Local or worker-backed Hosted Computer. Environment entries are
//! edited directly in the private configuration file (or in Settings) rather
//! than passed as CLI flags, so a credential never enters shell history or a
//! process list.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, bail};
use clap::Subcommand;

use neha::surface::CommandCall;
use neha_computer::local::mcp::{self, McpHost, ServerConfig};
use neha_space_api::responses::ComputerMcpTestResult;

use crate::cli::output::escape_text;
use crate::cli::resolve::resolve_computer;
use crate::client::{self, Credential};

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
        /// How long the server may take to start and handshake (default 60,
        /// at most 300).
        #[arg(long, value_name = "SECONDS")]
        startup_timeout_secs: Option<u64>,
        /// How long one tool call may take (default 180, at most 600).
        #[arg(long, value_name = "SECONDS")]
        call_timeout_secs: Option<u64>,
    },
    /// Remove one server from this machine's mcp.json.
    Remove {
        /// The server's configured name.
        name: String,
    },
    /// Start one configured server and verify its handshake and tool list.
    ///
    /// Without `--computer`, starts the server locally from this machine's
    /// `mcp.json`. With `--computer <COMPUTER>`, tests the saved server on
    /// that online Computer (by ID or unique name) through the Space.
    Test {
        /// The server's configured name.
        name: String,
        /// Test the saved server on this online Computer (ID or unique name) through the Space.
        #[arg(long, value_name = "COMPUTER")]
        computer: Option<String>,
        /// Print the test result as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(
    command: McpCommand,
    computer_home: Option<std::path::PathBuf>,
    desktop: bool,
) -> Result<()> {
    if let McpCommand::Test {
        name,
        computer: Some(computer),
        json,
    } = command
    {
        if computer_home.is_some() || desktop {
            bail!("--computer cannot be combined with --computer-home or --desktop");
        }
        return test_remote(computer, name, json).await;
    }
    let explicit_home = computer_home.is_some();
    let directory = resolve_directory(computer_home, desktop)?;
    let path = mcp::config_path(&directory);
    if let Some(hint) = desktop_hint(&directory, explicit_home, desktop) {
        eprintln!("{hint}");
    }
    match command {
        McpCommand::List => {
            print!("{}", list_text(&directory)?);
            println!("Configuration: {}", path.display());
            println!("{}", reconnect_hint());
            Ok(())
        }
        McpCommand::Add {
            name,
            command,
            args,
            cwd,
            idle_timeout_secs,
            startup_timeout_secs,
            call_timeout_secs,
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
                    startup_timeout_secs,
                    call_timeout_secs,
                },
            )?;
            println!("Added Computer MCP server {name:?} to {}.", path.display());
            println!(
                "Put any environment entries for it directly in that file; a credential does not belong on a command line."
            );
            println!("{}", reconnect_hint());
            Ok(())
        }
        McpCommand::Remove { name } => {
            mcp::remove_server(&directory, &name).map_err(anyhow::Error::msg)?;
            println!(
                "Removed Computer MCP server {name:?} from {}.",
                path.display()
            );
            println!("{}", reconnect_hint());
            Ok(())
        }
        McpCommand::Test {
            name,
            computer: None,
            json,
        } => test(&directory, &name, json).await,
        McpCommand::Test {
            computer: Some(_), ..
        } => unreachable!("remote test handled above"),
    }
}

/// The reconnect notice every `mcp` edit prints.
fn reconnect_hint() -> &'static str {
    "Restart or reconnect this Computer (neha computer run, or the Neha desktop app) after editing mcp.json so the Space receives the new server list."
}

fn resolve_directory(
    computer_home: Option<std::path::PathBuf>,
    desktop: bool,
) -> Result<std::path::PathBuf> {
    if let Some(directory) = computer_home {
        if desktop {
            bail!("pass either --computer-home or --desktop, not both");
        }
        return Ok(directory);
    }
    if desktop {
        return desktop_computer_home().ok_or_else(|| {
            anyhow::anyhow!(
                "cannot locate the Neha desktop app's Computer home on this platform; pass --computer-home <DIR>"
            )
        });
    }
    neha_computer_daemon::daemon::config_directory()
}

/// The Neha desktop app's Electron user data directory, when it can be found.
fn desktop_user_data() -> Option<std::path::PathBuf> {
    if let Some(home) = std::env::var_os("NEHA_DESKTOP_HOME").filter(|home| !home.is_empty()) {
        return Some(std::path::PathBuf::from(home));
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| {
                std::path::PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Neha")
            })
    }
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|appdata| !appdata.is_empty())
            .map(|appdata| std::path::PathBuf::from(appdata).join("Neha"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            return Some(xdg.join("Neha"));
        }
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| std::path::PathBuf::from(home).join(".config").join("Neha"))
    }
}

fn desktop_computer_home() -> Option<std::path::PathBuf> {
    desktop_user_data().map(|user_data| user_data.join("computer"))
}

/// A note when the desktop app's Computer home holds its own pairing file
/// while the CLI is about to read another directory's `mcp.json`.
fn desktop_hint(directory: &Path, explicit_home: bool, desktop: bool) -> Option<String> {
    if explicit_home || desktop || std::env::var_os("NEHA_COMPUTER_HOME").is_some() {
        return None;
    }
    let desktop = desktop_computer_home()?;
    if desktop == directory {
        return None;
    }
    let has_pairing = ["computer.json", "computers.json"]
        .iter()
        .any(|file| desktop.join(file).is_file());
    has_pairing.then(|| {
        format!(
            "Note: the Neha desktop app keeps its own Computer home at {}; pass --desktop (or --computer-home {}) to manage that Computer's mcp.json.",
            desktop.display(),
            desktop.display()
        )
    })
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
            "{name}\tconfigured\tcommand={}\targs={}\tenv={}\tidle_timeout_secs={}\tstartup_timeout_secs={}\tcall_timeout_secs={}\tcwd={}\n",
            server.command,
            server.args.len(),
            server.env.len(),
            server
                .idle_timeout_secs
                .unwrap_or(mcp::DEFAULT_IDLE_TIMEOUT_SECS),
            server
                .startup_timeout_secs
                .unwrap_or(mcp::DEFAULT_STARTUP_TIMEOUT_SECS),
            server
                .call_timeout_secs
                .unwrap_or(mcp::DEFAULT_CALL_TIMEOUT_SECS),
            server.cwd.as_deref().unwrap_or("."),
        ));
    }
    Ok(out)
}

fn add(directory: &Path, name: &str, server: ServerConfig) -> Result<()> {
    mcp::add_server(directory, name, server).map_err(anyhow::Error::msg)
}

async fn test(directory: &Path, name: &str, json: bool) -> Result<()> {
    let name = name.trim();
    let config = mcp::load_config(directory).map_err(anyhow::Error::msg)?;
    let path = mcp::config_path(directory);
    if !config.servers.contains_key(name) {
        let message = format!(
            "no Computer MCP server named {:?} is configured in {}",
            name,
            path.display()
        );
        if json {
            let result = ComputerMcpTestResult {
                server: name.to_owned(),
                connected: false,
                tool_count: 0,
                tools: Vec::new(),
                error: Some(message),
            };
            println!("{}", serde_json::to_string_pretty(&result)?);
            bail!(
                "Computer MCP server \"{}\" failed its connection test",
                escape_text(name)
            );
        }
        bail!(
            "no Computer MCP server named \"{}\" is configured in {}",
            escape_text(name),
            path.display()
        );
    }
    let host = McpHost::from_config(directory, config);
    let tools = match host.list_tools(name).await {
        Ok(tools) => tools,
        Err(error) => {
            host.shutdown().await;
            if json {
                let result = ComputerMcpTestResult {
                    server: name.to_owned(),
                    connected: false,
                    tool_count: 0,
                    tools: Vec::new(),
                    error: Some(error),
                };
                println!("{}", serde_json::to_string_pretty(&result)?);
                bail!(
                    "Computer MCP server \"{}\" failed its connection test",
                    escape_text(name)
                );
            }
            bail!("{}\nConfiguration: {}", escape_text(&error), path.display());
        }
    };
    host.shutdown().await;
    if json {
        let result = ComputerMcpTestResult {
            server: name.to_owned(),
            connected: true,
            tool_count: u32::try_from(tools.len()).unwrap_or(u32::MAX),
            tools: tools
                .into_iter()
                .map(|tool| neha_space_api::responses::ComputerMcpTestTool {
                    name: tool.name,
                    description: tool.description,
                })
                .collect(),
            error: None,
        };
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    let plural = if tools.len() == 1 { "" } else { "s" };
    println!(
        "{}: connected ({} tool{plural}) using {}.",
        escape_text(name),
        tools.len(),
        path.display()
    );
    for tool in tools {
        println!("  - {}", escape_text(&tool.name));
    }
    Ok(())
}

async fn test_remote(computer_ref: String, server: String, json: bool) -> Result<()> {
    let credential = Credential::load()?;
    let computer = resolve_computer(&credential, &computer_ref).await?;
    let result: ComputerMcpTestResult = client::command_typed(
        &credential,
        CommandCall::ComputerMcpTest { computer, server },
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        if !result.connected {
            bail!(
                "Computer MCP server \"{}\" failed its connection test",
                escape_text(&result.server)
            );
        }
        return Ok(());
    }
    for line in remote_test_lines(&result) {
        println!("{line}");
    }
    if !result.connected {
        let reason = result
            .error
            .as_deref()
            .unwrap_or("the Computer MCP server failed to start or list its tools");
        bail!("{}", escape_text(reason));
    }
    Ok(())
}

fn remote_test_lines(result: &ComputerMcpTestResult) -> Vec<String> {
    if !result.connected {
        return Vec::new();
    }
    let plural = if result.tool_count == 1 { "" } else { "s" };
    let mut lines = vec![format!(
        "{}: connected ({} tool{plural}).",
        escape_text(&result.server),
        result.tool_count
    )];
    for tool in &result.tools {
        lines.push(format!("  - {}", escape_text(&tool.name)));
    }
    let total = usize::try_from(result.tool_count).unwrap_or(result.tools.len());
    if total > result.tools.len() {
        lines.push(format!("  ... and {} more", total - result.tools.len()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
                        ..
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
    fn computer_home_and_desktop_flags_parse_before_or_after_the_subcommand() {
        use crate::cli::{Cli, Top};
        use clap::Parser as _;

        for argv in [
            vec![
                "neha",
                "computer",
                "mcp",
                "--computer-home",
                "/tmp/owned-computer",
                "list",
            ],
            vec![
                "neha",
                "computer",
                "mcp",
                "list",
                "--computer-home",
                "/tmp/owned-computer",
            ],
        ] {
            match Cli::try_parse_from(argv)
                .expect("global --computer-home parses")
                .command
            {
                Top::Computer {
                    command:
                        super::super::ComputerCommand::Mcp {
                            computer_home,
                            desktop,
                            command,
                        },
                } => {
                    assert_eq!(
                        computer_home.as_deref(),
                        Some(Path::new("/tmp/owned-computer"))
                    );
                    assert!(!desktop);
                    assert!(matches!(command, McpCommand::List));
                }
                _ => panic!("computer mcp list did not parse"),
            }
        }
        match Cli::try_parse_from(["neha", "computer", "mcp", "--desktop", "list"])
            .expect("--desktop parses")
            .command
        {
            Top::Computer {
                command:
                    super::super::ComputerCommand::Mcp {
                        computer_home,
                        desktop,
                        ..
                    },
            } => {
                assert!(computer_home.is_none());
                assert!(desktop);
            }
            _ => panic!("computer mcp --desktop list did not parse"),
        }
        assert!(resolve_directory(Some(PathBuf::from("/tmp/a")), true).is_err());
        assert_eq!(
            resolve_directory(Some(PathBuf::from("/tmp/a")), false).unwrap(),
            PathBuf::from("/tmp/a")
        );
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
                startup_timeout_secs: None,
                call_timeout_secs: None,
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
                    startup_timeout_secs: None,
                    call_timeout_secs: None,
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
            startup_timeout_secs: None,
            call_timeout_secs: None,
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
                startup_timeout_secs: None,
                call_timeout_secs: None,
            },
        )
        .unwrap();
        test(directory.path(), "fake", false).await.unwrap();
        assert!(test(directory.path(), "missing", false).await.is_err());
    }

    #[test]
    fn remote_test_flag_parses_and_formats_connected_output() {
        use crate::cli::{Cli, Top};
        use clap::Parser as _;

        let computer_id = neha::id::Id::new();
        let id_text = computer_id.to_string();
        match Cli::try_parse_from([
            "neha",
            "computer",
            "mcp",
            "test",
            "playwright",
            "--computer",
            &id_text,
            "--json",
        ])
        .expect("computer mcp test --computer parses")
        .command
        {
            Top::Computer {
                command:
                    super::super::ComputerCommand::Mcp {
                        command:
                            McpCommand::Test {
                                name,
                                computer,
                                json,
                            },
                        ..
                    },
            } => {
                assert_eq!(name, "playwright");
                assert_eq!(computer.as_deref(), Some(id_text.as_str()));
                assert!(json);
            }
            _ => panic!("computer mcp test --computer did not parse"),
        }

        let lines = remote_test_lines(&ComputerMcpTestResult {
            server: "playwright".to_owned(),
            connected: true,
            tool_count: 1,
            tools: vec![neha_space_api::responses::ComputerMcpTestTool {
                name: "navigate".to_owned(),
                description: "Open a URL.".to_owned(),
            }],
            error: None,
        });
        assert_eq!(
            lines,
            vec!["playwright: connected (1 tool).", "  - navigate"]
        );
    }
}
