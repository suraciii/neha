//! The `neha mcp` command family.

use std::io::IsTerminal as _;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::McpScope;
use neha::surface::{CommandCall, McpAdd};
use serde_json::Value;

use super::{CleanupStyle, cleanup_notice, escape_text, id_of, text_of};
use crate::client::{self, Credential};

use sign_in::{SIGN_IN_TIMEOUT, SignInReceiver, mcp_sign_in_start};

mod sign_in;

#[derive(Subcommand)]
pub(super) enum McpCommand {
    /// Connect an MCP server.
    ///
    /// The credential comes from NEHA_MCP_TOKEN, never from the command line.
    /// With the token set, the Space connects the server at once; naming an
    /// existing Space server again attaches the credential to it.
    ///
    /// Without an address, the command attaches the Space's credential to an
    /// existing package's stdio server of that name; only the Admin may do
    /// that, and the token is asked for when the environment carries none.
    ///
    /// Without the token, an HTTP server is tried anonymously. If it requires
    /// a credential, the command opens the browser to sign in. The sign-in is
    /// bound to a loopback receiver this command runs, so the browser brings
    /// the answer back to the terminal. Naming an existing server of the same
    /// name and address attaches your own credential to it; a new server enters
    /// the Space when the sign-in finishes.
    Add {
        /// The server's name, unique in the Space: letters, digits, or hyphens.
        name: String,
        /// The address it speaks Streamable HTTP at; omit it to attach the
        /// Space credential to a package's existing stdio server of this name.
        url: Option<String>,
        /// Connect it for the signed-in User alone; without it the Space is
        /// the scope, which only the Admin may add to.
        #[arg(long, value_parser = parse_mcp_scope)]
        scope: Option<McpScope>,
    },
    /// List the MCP servers you may see.
    List,
    /// Disconnect an MCP server.
    Remove {
        /// The server identifier.
        server: Id,
    },
}

/// Parses an MCP server's scope.
///
/// A server added without `--scope user` belongs to the Space, so `user` is
/// the only value the option spells.
fn parse_mcp_scope(value: &str) -> Result<McpScope> {
    match value {
        "user" => Ok(McpScope::User),
        other => bail!("unknown scope {other:?}; --scope takes user, and the Space is the default"),
    }
}

/// Connects, lists, and disconnects MCP servers.
pub(super) async fn run(command: McpCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        McpCommand::Add { name, url, scope } => {
            let scope = scope.unwrap_or(McpScope::Space);
            // An omitted address names a package's existing stdio server: no
            // server is created, and only the Space's own credential can be
            // attached to it.
            let url = url.unwrap_or_default();
            let token = match mcp_credential() {
                Some(token) => Some(token),
                // A stdio server has no address to sign in to, so the attach
                // asks for the token instead of opening a browser.
                None if url.trim().is_empty() => Some(read_mcp_credential()?),
                None => None,
            };
            match mcp_add_plan(&name, &url, scope, token) {
                McpAddPlan::Add(arguments) => {
                    let result =
                        client::command(&credential, CommandCall::McpAdd(arguments)).await?;
                    for line in mcp_add_lines(&result)? {
                        println!("{line}");
                    }
                }
                McpAddPlan::Probe(arguments) => {
                    // A Member may attach a personal credential to an existing
                    // Space server, but an anonymous Space-scoped probe would
                    // be refused before the server is found. Look first so the
                    // existing-server paths never depend on that probe.
                    let list = client::command(&credential, CommandCall::McpList).await?;
                    match existing_mcp_add(&list, &name, &url)? {
                        ExistingMcpAdd::Connected(row) | ExistingMcpAdd::Keep(row) => {
                            for line in mcp_existing_lines(row)? {
                                println!("{line}");
                            }
                        }
                        ExistingMcpAdd::SignIn(server) => {
                            mcp_sign_in(&credential, &name, &url, scope, Some(server)).await?;
                        }
                        ExistingMcpAdd::Probe => {
                            let probe =
                                client::command(&credential, CommandCall::McpAdd(arguments))
                                    .await?;
                            match anonymous_mcp_add(&probe)? {
                                AnonymousMcpAdd::Connected | AnonymousMcpAdd::Keep => {
                                    mcp_register_anonymous(&credential, &name, &url, scope).await?;
                                }
                                AnonymousMcpAdd::SignIn => {
                                    mcp_sign_in(&credential, &name, &url, scope, None).await?;
                                }
                            }
                        }
                    }
                }
                McpAddPlan::SignIn => {
                    mcp_sign_in(&credential, &name, &url, scope, None).await?;
                }
            }
        }
        McpCommand::List => {
            let list = client::command(&credential, CommandCall::McpList).await?;
            for row in mcp_rows(&list)? {
                println!("{row}");
            }
        }
        McpCommand::Remove { server } => {
            let result = client::command(&credential, CommandCall::McpRemove { server }).await?;
            for line in mcp_remove_lines(&result) {
                println!("{line}");
            }
        }
    }

    Ok(())
}

/// The lines `neha mcp remove` prints: the removal, and the cleanup its answer
/// still owes or has finished.
///
/// The cleanup sentence is the one the package commands print, so an operator
/// reads the same words and the same retry instruction wherever a Space
/// reports a cleanup.
fn mcp_remove_lines(result: &Value) -> Vec<String> {
    let shown = result
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("the server");
    let mut lines = vec![format!("Removed MCP server {shown}.")];
    if let Some(cleanup) = cleanup_notice(result, CleanupStyle::Retry) {
        lines.push(cleanup);
    }
    lines
}

/// What one `neha mcp add` sends first: a registration, a read-only anonymous
/// probe, or a browser sign-in when no HTTP probe is available.
#[derive(Debug, PartialEq)]
enum McpAddPlan {
    /// Registers the server with the credential the environment carries.
    Add(McpAdd),
    /// Checks whether an HTTP server accepts an anonymous handshake.
    Probe(McpAdd),
    /// Starts a browser sign-in bound to the command's loopback receiver.
    SignIn,
}

/// Decides how one `neha mcp add` connects its server.
///
/// A credential argument would outlive the command in a shell history and a
/// process listing, so `NEHA_MCP_TOKEN` (or, for an attach without an address,
/// the terminal prompt) is its only source. An HTTP address is first probed
/// without one, so a public server needs no browser. An empty `url` is passed
/// through: the Space reads it as the existing package stdio server of that
/// name.
fn mcp_add_plan(name: &str, url: &str, scope: McpScope, credential: Option<String>) -> McpAddPlan {
    match credential {
        Some(credential) => McpAddPlan::Add(McpAdd {
            name: name.to_owned(),
            url: url.to_owned(),
            scope,
            credential: Some(credential),
            probe_only: false,
        }),
        None if url.trim().is_empty() => McpAddPlan::SignIn,
        None => McpAddPlan::Probe(McpAdd {
            name: name.to_owned(),
            url: url.to_owned(),
            scope,
            credential: None,
            probe_only: true,
        }),
    }
}

/// What an anonymous `mcp add` answer asks the CLI to do next.
#[derive(Debug, PartialEq)]
enum AnonymousMcpAdd {
    /// The public server answered the handshake.
    Connected,
    /// The server needs a credential, so the command starts a sign-in.
    SignIn,
    /// The server could not be reached; register it for a later retry.
    Keep,
}

/// Classifies one anonymous `mcp add` answer without trusting its display text.
fn anonymous_mcp_add(result: &Value) -> Result<AnonymousMcpAdd> {
    if result.get("connected").and_then(Value::as_bool) == Some(true) {
        return Ok(AnonymousMcpAdd::Connected);
    }
    if result.get("reason").and_then(Value::as_str) == Some("auth_required") {
        return Ok(AnonymousMcpAdd::SignIn);
    }

    Ok(AnonymousMcpAdd::Keep)
}

/// What a tokenless HTTP add does when the Space already lists the server.
#[derive(Debug, PartialEq)]
enum ExistingMcpAdd<'a> {
    /// The registered server is connected; print it without a probe or sign-in.
    Connected(&'a Value),
    /// The registered server cannot connect but did not refuse a credential;
    /// keep it and print its state without starting OAuth.
    Keep(&'a Value),
    /// The registered server needs the caller's own credential; carry the id
    /// from this listing so sign-in cannot switch to a replacement server.
    SignIn(Id),
    /// No server has this name and address, so probe the endpoint first.
    Probe,
}

/// Classifies the pre-probe `mcp_list` answer for a tokenless HTTP add.
fn existing_mcp_add<'a>(list: &'a Value, name: &str, url: &str) -> Result<ExistingMcpAdd<'a>> {
    let Some(row) = existing_server_row(list, name, url)? else {
        return Ok(ExistingMcpAdd::Probe);
    };
    if row.get("connected").and_then(Value::as_bool) == Some(true) {
        return Ok(ExistingMcpAdd::Connected(row));
    }
    if row.get("reason").and_then(Value::as_str) == Some("auth_required") {
        return Ok(ExistingMcpAdd::SignIn(id_of(row, "server")?));
    }

    Ok(ExistingMcpAdd::Keep(row))
}

/// The two lines `neha mcp add` prints for a registered server.
fn mcp_add_lines(result: &Value) -> Result<Vec<String>> {
    let server = id_of(result, "server")?;
    let name = result
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut lines = if result
        .get("url")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        vec![format!(
            "Attached the Space credential to MCP server {server} ({name})."
        )]
    } else {
        vec![format!(
            "Added MCP server {server} ({name}) at {}.",
            result
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
        )]
    };
    lines.push(format!(
        "  scope: {}; {}",
        mcp_scope_label(result),
        mcp_connection_label(result)
    ));

    Ok(lines)
}

/// The two lines a duplicate public registration prints for the server already
/// in the Space.
fn mcp_existing_lines(result: &Value) -> Result<Vec<String>> {
    let server = id_of(result, "server")?;
    let name = result
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let url = result
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Ok(vec![
        format!("MCP server {server} ({name}) is already registered at {url}."),
        format!(
            "  scope: {}; {}",
            mcp_scope_label(result),
            mcp_connection_label(result)
        ),
    ])
}

/// Registers a server after an anonymous probe, or reports the same server if
/// another client registered it first.
async fn mcp_register_anonymous(
    credential: &Credential,
    name: &str,
    url: &str,
    scope: McpScope,
) -> Result<()> {
    let arguments = McpAdd {
        name: name.to_owned(),
        url: url.to_owned(),
        scope,
        credential: None,
        probe_only: false,
    };
    match client::command(credential, CommandCall::McpAdd(arguments)).await {
        Ok(result) => {
            for line in mcp_add_lines(&result)? {
                println!("{line}");
            }
        }
        Err(error) => {
            let list = client::command(credential, CommandCall::McpList).await?;
            let Some(row) = existing_server_row(&list, name, url)? else {
                return Err(error);
            };
            for line in mcp_existing_lines(row)? {
                println!("{line}");
            }
        }
    }

    Ok(())
}

/// Runs the existing browser sign-in for one tokenless HTTP add.
async fn mcp_sign_in(
    credential: &Credential,
    name: &str,
    url: &str,
    scope: McpScope,
    existing: Option<Id>,
) -> Result<()> {
    // A tokenless add binds its own loopback receiver before it starts the
    // sign-in: the authorization server then brings the browser back to this
    // command, not to the Space.
    //
    // One deadline covers the optional lookup of a legacy caller, starting the
    // sign-in, waiting for the browser, and finishing the exchange.
    let deadline = tokio::time::Instant::now() + SIGN_IN_TIMEOUT;
    let existing = match existing {
        Some(server) => Some(server),
        None => mcp_existing_server(credential, name, url, deadline).await?,
    };
    let receiver = SignInReceiver::bind().await?;
    let start = mcp_sign_in_start(name, url, scope, receiver.redirect_uri(), existing);
    // An existing server takes the caller's own credential; a new server keeps
    // the scope the command asked for.
    let reported_scope = if existing.is_some() {
        McpScope::User
    } else {
        scope
    };
    sign_in::run(
        credential,
        deadline,
        start,
        name,
        url,
        reported_scope,
        receiver,
    )
    .await
}

/// The server a tokenless `neha mcp add` names, when the Space already holds it.
///
/// A sign-in attaches the caller's credential to the server the Space already
/// holds under the same name and address; it never registers a second server
/// under that name, so a name held at another address is a refusal. The list is
/// one step of the sign-in, so it is bounded by the sign-in's deadline like the
/// commands that follow it.
async fn mcp_existing_server(
    credential: &Credential,
    name: &str,
    url: &str,
    deadline: tokio::time::Instant,
) -> Result<Option<Id>> {
    let list = sign_in::sign_in_command(credential, deadline, CommandCall::McpList).await?;
    existing_server(&list, name, url)
}

/// Reads the server a `mcp_list` answer holds under `name`.
fn existing_server_row<'a>(list: &'a Value, name: &str, url: &str) -> Result<Option<&'a Value>> {
    let rows = list.as_array().context("no MCP servers in the answer")?;
    let Some(row) = rows
        .iter()
        .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
    else {
        return Ok(None);
    };
    if row.get("url").and_then(Value::as_str) != Some(url.trim()) {
        bail!("the Space already holds an MCP server named {name:?} at another address");
    }
    Ok(Some(row))
}

/// Reads the identifier of the server a `mcp_list` answer holds under `name`.
fn existing_server(list: &Value, name: &str, url: &str) -> Result<Option<Id>> {
    existing_server_row(list, name, url)?
        .map(|row| id_of(row, "server"))
        .transpose()
}

/// One row per MCP server: server, name, scope, who connected it, how the
/// Space reaches it, and connection state.
fn mcp_rows(list: &Value) -> Result<Vec<String>> {
    list.as_array()
        .context("no MCP servers in the answer")?
        .iter()
        .map(mcp_row)
        .collect()
}

/// Formats one MCP server as a single line.
fn mcp_row(server: &Value) -> Result<String> {
    Ok(format!(
        "{}  {}  {}  by {}  {}  {}",
        id_of(server, "server")?,
        server
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        mcp_scope_label(server),
        server.get("by").and_then(Value::as_str).unwrap_or("-"),
        mcp_reach_label(server),
        mcp_connection_label(server)
    ))
}

/// The way one MCP server view is reached: an HTTP server's address, or a
/// stdio server's transport and command line.
///
/// Every field the package supplies is escaped: a command, an argument, or an
/// address may hold a newline or a terminal escape, and the row must stay one
/// line the reader's terminal cannot rewrite.
pub(super) fn mcp_reach_label(server: &Value) -> String {
    if server.get("transport").and_then(Value::as_str) != Some("stdio") {
        return escape_text(
            server
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
    }
    let mut line = String::from("stdio");
    if let Some(command) = server.get("command").and_then(Value::as_str) {
        line.push(' ');
        line.push_str(&escape_text(command));
    }
    if let Some(arguments) = server.get("args").and_then(Value::as_array) {
        for argument in arguments.iter().filter_map(Value::as_str) {
            line.push(' ');
            line.push_str(&escape_text(argument));
        }
    }
    line
}

/// The scope of one MCP server view: the Space, or the User who connected it.
fn mcp_scope_label(server: &Value) -> String {
    let scope = match server.get("scope").and_then(Value::as_str) {
        Some("user") => McpScope::User,
        _ => McpScope::Space,
    };
    let user = server
        .get("user")
        .and_then(Value::as_str)
        .and_then(|user| user.parse().ok());
    mcp_scope_text(scope, user)
}

/// Names where one MCP server's credential belongs: the Space, or the User who
/// connected it.
pub(super) fn mcp_scope_text(scope: McpScope, user: Option<Id>) -> String {
    match (scope, user) {
        (McpScope::User, Some(user)) => format!("user {user}"),
        (McpScope::User, None) => "user".to_owned(),
        (McpScope::Space, _) => "space".to_owned(),
    }
}

/// Whether one MCP server view says the Space reached the server.
fn mcp_connection_label(server: &Value) -> &'static str {
    if server
        .get("connected")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "connected"
    } else {
        "not connected"
    }
}

/// The credential an `mcp add` sends, which only the environment carries.
///
/// A credential argument would outlive the command in a shell history and a
/// process listing, so `NEHA_MCP_TOKEN` is its only source. Absent, the command
/// opens a browser sign-in for the credential instead; an attach without an
/// address asks for the token on the terminal, because a stdio server has no
/// address to sign in to.
fn mcp_credential() -> Option<String> {
    std::env::var("NEHA_MCP_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
}

/// The MCP credential an `mcp add` attach asks for when the environment
/// carries none.
///
/// Attaching the Space's credential to a package's stdio server has no address
/// to sign in to, so the command prompts for the token. A non-interactive run
/// must set `NEHA_MCP_TOKEN`: a prompt would read nothing and block.
fn read_mcp_credential() -> Result<String> {
    if !std::io::stdin().is_terminal() {
        bail!(
            "attaching the Space's MCP credential needs NEHA_MCP_TOKEN when stdin is not a \
             terminal"
        );
    }
    let token = rpassword::prompt_password("MCP access token: ")
        .context("cannot read the MCP credential")?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        bail!("an MCP server's credential is not empty");
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory as _, Parser as _};
    use neha::id::Id;
    use neha::record::McpScope;
    use neha::surface::{McpAdd, McpSignInStart};
    use serde_json::json;

    use crate::cli::{Cli, Top};

    use super::sign_in::mcp_sign_in_start;
    use super::{
        AnonymousMcpAdd, ExistingMcpAdd, McpAddPlan, McpCommand, anonymous_mcp_add,
        existing_mcp_add, existing_server, existing_server_row, mcp_add_lines, mcp_add_plan,
        mcp_existing_lines, mcp_remove_lines, mcp_row, mcp_rows,
    };

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[cfg(unix)]
    #[test]
    fn the_mcp_commands_parse() {
        match parse(&["mcp", "add", "weather", "https://mcp.example.com/mcp"]) {
            Top::Mcp {
                command: McpCommand::Add { name, url, scope },
            } => {
                assert_eq!(name, "weather");
                assert_eq!(url.as_deref(), Some("https://mcp.example.com/mcp"));
                assert_eq!(scope.unwrap_or(McpScope::Space), McpScope::Space);
            }
            _ => panic!("mcp add did not parse"),
        }
        // The address is optional: an omitted one names an existing stdio
        // server the Admin attaches the Space's credential to.
        match parse(&["mcp", "add", "weather"]) {
            Top::Mcp {
                command: McpCommand::Add { name, url, .. },
            } => {
                assert_eq!(name, "weather");
                assert_eq!(url, None);
            }
            _ => panic!("mcp add without an address did not parse"),
        }
        match parse(&[
            "mcp",
            "add",
            "weather",
            "https://mcp.example.com/mcp",
            "--scope",
            "user",
        ]) {
            Top::Mcp {
                command: McpCommand::Add { scope, .. },
            } => assert_eq!(scope, Some(McpScope::User)),
            _ => panic!("mcp add --scope user did not parse"),
        }
        assert!(matches!(
            parse(&["mcp", "list"]),
            Top::Mcp {
                command: McpCommand::List
            }
        ));
        let server = Id::new();
        let server_text = server.to_string();
        match parse(&["mcp", "remove", server_text.as_str()]) {
            Top::Mcp {
                command: McpCommand::Remove { server: shown },
            } => assert_eq!(shown, server),
            _ => panic!("mcp remove did not parse"),
        }
        for line in [
            vec!["mcp", "remove"],
            vec![
                "mcp",
                "add",
                "weather",
                "https://mcp.example.com/mcp",
                "--scope",
                "space",
            ],
        ] {
            let refused = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()));
            assert!(refused.is_err(), "{line:?} must be refused");
        }
    }

    #[test]
    fn mcp_rows_show_the_server_scope_reach_and_connection() {
        let server = Id::new();
        let local = Id::new();
        let user_server = Id::new();
        let user = Id::new();
        let by = Id::new();
        let list = json!([
            {
                "server": server,
                "name": "weather",
                "transport": "streamable-http",
                "url": "https://mcp.example.com/mcp",
                "scope": "space",
                "by": by,
                "connected": true,
            },
            {
                "server": local,
                "name": "notes",
                "transport": "stdio",
                "url": null,
                "command": "./bin/notes",
                "args": ["--root", "${PLUGIN_DATA}", "--label", "My notes"],
                "scope": "space",
                "by": by,
                "connected": false,
            },
            {
                "server": user_server,
                "name": "mine",
                "transport": "streamable-http",
                "url": "http://127.0.0.1:9000/mcp",
                "scope": "user",
                "user": user,
                "by": user,
                "connected": false,
            },
        ]);
        assert_eq!(
            mcp_rows(&list).unwrap(),
            vec![
                format!(
                    "{server}  weather  space  by {by}  https://mcp.example.com/mcp  connected"
                ),
                format!(
                    "{local}  notes  space  by {by}  stdio ./bin/notes --root ${{PLUGIN_DATA}} --label My notes  not connected"
                ),
                format!(
                    "{user_server}  mine  user {user}  by {user}  http://127.0.0.1:9000/mcp  not connected"
                ),
            ]
        );
        // A row written before the transport was named still reads as an
        // address, and a stdio row without arguments prints its command alone.
        assert_eq!(
            mcp_row(&json!({"server": server, "name": "bare", "url": "https://x/"})).unwrap(),
            format!("{server}  bare  space  by -  https://x/  not connected")
        );
        assert_eq!(
            mcp_row(&json!({"server": local, "name": "solo", "transport": "stdio", "command": "./bin/solo"}))
                .unwrap(),
            format!("{local}  solo  space  by -  stdio ./bin/solo  not connected")
        );
        assert_eq!(mcp_rows(&json!([])).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn mcp_rows_escape_the_package_controlled_reach_fields() {
        let server = Id::new();
        // A command and an argument are package data: they may hold a
        // newline, a terminal escape, or a backslash that would otherwise
        // stand for one. The row stays one plain line.
        let row = mcp_row(&json!({
            "server": server,
            "name": "notes",
            "transport": "stdio",
            "command": "./bin/no\ntes",
            "args": ["--title", "a\nb\u{001b}[2Jc\\d", "\u{0007}bell"],
        }))
        .unwrap();
        assert_eq!(
            row,
            format!(
                "{server}  notes  space  by -  stdio ./bin/no\\ntes --title a\\nb\\u{{001b}}[2Jc\\\\d \\u{{0007}}bell  not connected"
            )
        );
        assert!(
            row.chars().all(|ch| !ch.is_control()),
            "no raw control character reaches the terminal: {row:?}"
        );

        // An address is package data too, and an ordinary one is unchanged.
        assert_eq!(
            mcp_row(&json!({
                "server": server,
                "name": "web",
                "transport": "streamable-http",
                "url": "https://x/\u{001b}[2J\\",
            }))
            .unwrap(),
            format!("{server}  web  space  by -  https://x/\\u{{001b}}[2J\\\\  not connected")
        );
        assert_eq!(
            mcp_row(&json!({"server": server, "name": "docs", "url": "https://x/mcp"})).unwrap(),
            format!("{server}  docs  space  by -  https://x/mcp  not connected")
        );
    }

    #[test]
    fn an_mcp_removal_reports_the_cleanup_its_answer_carries() {
        // A removal the Space finished its cleanup for leaves one line.
        let clean = json!({"server": Id::new(), "name": "weather"});
        assert_eq!(
            mcp_remove_lines(&clean),
            vec!["Removed MCP server weather.".to_owned()]
        );

        // A cleanup the Space still owes is reported on the next line, escaped
        // into one line so a warning cannot rewrite the terminal, and names the
        // retry that finishes it.
        let owes = json!({
            "server": Id::new(),
            "name": "weather",
            "cleanup": "incomplete: an MCP server's Vault credential could not be discarded\n\u{1b}[31m",
        });
        let lines = mcp_remove_lines(&owes);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "Removed MCP server weather.");
        assert_eq!(
            lines[1],
            "Cleanup incomplete: an MCP server's Vault credential could not be discarded\\n\\u{001b}[31m. Run the command again to finish it."
        );

        // A retry that finished the cleanup says so, and asks for no other.
        let finished = json!({"server": Id::new(), "name": "weather", "cleanup": "finished"});
        assert_eq!(
            mcp_remove_lines(&finished),
            vec![
                "Removed MCP server weather.".to_owned(),
                "Cleanup finished.".to_owned(),
            ]
        );

        // The Space may hold no name for the server; the line still says which
        // server was removed.
        assert_eq!(
            mcp_remove_lines(&json!({"server": Id::new()})),
            vec!["Removed MCP server the server.".to_owned()]
        );
    }

    #[test]
    fn an_mcp_add_sends_the_environment_token_or_probes_anonymously() {
        // The environment's token connects at once, as it did before the
        // browser sign-in existed.
        assert_eq!(
            mcp_add_plan(
                "weather",
                "https://mcp.example.com/mcp",
                McpScope::Space,
                Some("secret".to_owned()),
            ),
            McpAddPlan::Add(McpAdd {
                name: "weather".to_owned(),
                url: "https://mcp.example.com/mcp".to_owned(),
                scope: McpScope::Space,
                credential: Some("secret".to_owned()),
                probe_only: false,
            })
        );

        // An omitted address is passed through empty: the Space reads it as
        // the existing package stdio server of that name, so the plan names no
        // address and the command creates nothing.
        assert_eq!(
            mcp_add_plan("local", "", McpScope::Space, Some("secret".to_owned())),
            McpAddPlan::Add(McpAdd {
                name: "local".to_owned(),
                url: String::new(),
                scope: McpScope::Space,
                credential: Some("secret".to_owned()),
                probe_only: false,
            })
        );

        // Without one an HTTP address is probed anonymously. Only an
        // auth_required answer starts the browser sign-in.
        assert_eq!(
            mcp_add_plan("weather", "http://127.0.0.1:9000/mcp", McpScope::User, None),
            McpAddPlan::Probe(McpAdd {
                name: "weather".to_owned(),
                url: "http://127.0.0.1:9000/mcp".to_owned(),
                scope: McpScope::User,
                credential: None,
                probe_only: true,
            })
        );

        // An addressless attach still takes the existing sign-in plan when no
        // credential was supplied; the command itself prompts before this point.
        assert_eq!(
            mcp_add_plan("local", "", McpScope::Space, None),
            McpAddPlan::SignIn
        );

        // A new server: the sign-in names the server and scope the Space
        // registers when it finishes, and binds the command's loopback
        // receiver as the browser's way back.
        let redirect = "http://127.0.0.1:4711/callback";
        assert_eq!(
            mcp_sign_in_start(
                "weather",
                "http://127.0.0.1:9000/mcp",
                McpScope::User,
                redirect,
                None,
            ),
            McpSignInStart {
                server: None,
                name: Some("weather".to_owned()),
                url: Some("http://127.0.0.1:9000/mcp".to_owned()),
                scope: Some(McpScope::User),
                redirect_uri: Some(redirect.to_owned()),
            }
        );

        // A server the Space already holds under the same name and address
        // takes the caller's own credential, so the sign-in names only that
        // server.
        let existing = Id::new();
        assert_eq!(
            mcp_sign_in_start(
                "weather",
                "http://127.0.0.1:9000/mcp",
                McpScope::User,
                redirect,
                Some(existing),
            ),
            McpSignInStart {
                server: Some(existing),
                name: None,
                url: None,
                scope: None,
                redirect_uri: Some(redirect.to_owned()),
            }
        );
    }

    #[test]
    fn an_anonymous_mcp_add_that_connects_prints_the_added_lines() {
        let server = Id::new();
        let user = Id::new();
        let result = json!({
            "server": server,
            "name": "context7",
            "url": "https://mcp.example.com/mcp",
            "scope": "user",
            "user": user,
            "connected": true,
        });

        assert_eq!(
            anonymous_mcp_add(&json!({"connected": true})).unwrap(),
            AnonymousMcpAdd::Connected
        );
        assert_eq!(
            mcp_add_lines(&result).unwrap(),
            vec![
                format!("Added MCP server {server} (context7) at https://mcp.example.com/mcp."),
                format!("  scope: user {user}; connected"),
            ]
        );
    }

    #[test]
    fn an_anonymous_mcp_add_that_requires_auth_starts_a_sign_in() {
        let result = json!({
            "name": "private",
            "url": "https://mcp.example.com/mcp",
            "scope": "space",
            "connected": false,
            "reason": "auth_required",
        });

        assert_eq!(anonymous_mcp_add(&result).unwrap(), AnonymousMcpAdd::SignIn);
    }

    #[test]
    fn an_anonymous_mcp_add_that_cannot_connect_still_registers() {
        let server = Id::new();
        for reason in ["unreachable", "failed"] {
            assert_eq!(
                anonymous_mcp_add(&json!({"connected": false, "reason": reason})).unwrap(),
                AnonymousMcpAdd::Keep,
                "{reason} still registers the server for a later retry"
            );
            let result = json!({
                "server": server,
                "name": "broken",
                "url": "https://mcp.example.com/mcp",
                "scope": "space",
                "connected": false,
                "reason": reason,
            });
            assert_eq!(
                mcp_add_lines(&result).unwrap(),
                vec![
                    format!("Added MCP server {server} (broken) at https://mcp.example.com/mcp."),
                    "  scope: space; not connected".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn an_existing_public_server_is_reported_without_a_sign_in() {
        let server = Id::new();
        let list = json!([{
            "server": server,
            "name": "context7",
            "url": "https://mcp.example.com/mcp",
            "scope": "space",
            "connected": true,
        }]);
        let row = existing_server_row(&list, "context7", "https://mcp.example.com/mcp")
            .unwrap()
            .expect("the public server is already registered");

        assert_eq!(
            existing_mcp_add(&list, "context7", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::Connected(row)
        );
        assert_eq!(
            mcp_existing_lines(row).unwrap(),
            vec![
                format!(
                    "MCP server {server} (context7) is already registered at https://mcp.example.com/mcp."
                ),
                "  scope: space; connected".to_owned(),
            ]
        );
    }

    #[test]
    fn an_existing_auth_required_server_keeps_its_identity_through_sign_in() {
        let server = Id::new();
        let list = json!([{
            "server": server,
            "name": "private",
            "url": "https://mcp.example.com/mcp",
            "scope": "space",
            "connected": false,
            "reason": "auth_required",
        }]);

        assert_eq!(
            existing_mcp_add(&list, "private", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::SignIn(server)
        );

        // If the server disappears after the list, sign-in still names that
        // exact id. The Space refuses the missing server; the CLI has no
        // name/url/scope fallback that could register a replacement.
        let redirect = "http://127.0.0.1:4711/callback";
        assert_eq!(
            mcp_sign_in_start(
                "private",
                "https://mcp.example.com/mcp",
                McpScope::Space,
                redirect,
                Some(server),
            ),
            McpSignInStart {
                server: Some(server),
                name: None,
                url: None,
                scope: None,
                redirect_uri: Some(redirect.to_owned()),
            }
        );
    }

    #[test]
    fn an_existing_unreachable_server_is_reported_without_a_sign_in() {
        let server = Id::new();
        for reason in ["unreachable", "failed"] {
            let list = json!([{
                "server": server,
                "name": "broken",
                "url": "https://mcp.example.com/mcp",
                "scope": "space",
                "connected": false,
                "reason": reason,
            }]);
            let row = existing_server_row(&list, "broken", "https://mcp.example.com/mcp")
                .unwrap()
                .expect("the unconnected server is already registered");

            assert_eq!(
                existing_mcp_add(&list, "broken", "https://mcp.example.com/mcp").unwrap(),
                ExistingMcpAdd::Keep(row),
                "{reason} must not start OAuth"
            );
            assert_eq!(
                mcp_existing_lines(row).unwrap(),
                vec![
                    format!(
                        "MCP server {server} (broken) is already registered at https://mcp.example.com/mcp."
                    ),
                    "  scope: space; not connected".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn a_new_server_is_probed_only_after_the_list_misses() {
        let list = json!([{
            "server": Id::new(),
            "name": "other",
            "url": "https://other.example.com/mcp",
            "scope": "space",
            "connected": true,
        }]);

        assert_eq!(
            existing_mcp_add(&list, "context7", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::Probe
        );
    }

    #[test]
    fn an_mcp_add_keeps_the_stdio_attach_lines() {
        let server = Id::new();
        let result = json!({
            "server": server,
            "name": "local",
            "url": null,
            "scope": "space",
            "connected": true,
        });

        assert_eq!(
            mcp_add_lines(&result).unwrap(),
            vec![
                format!("Attached the Space credential to MCP server {server} (local)."),
                "  scope: space; connected".to_owned(),
            ]
        );
    }

    #[test]
    fn an_mcp_add_address_is_optional_and_its_help_states_the_attach() {
        let Top::Mcp {
            command: McpCommand::Add { name, url, .. },
        } = parse(&["mcp", "add", "local"])
        else {
            panic!("`mcp add <name>` parses");
        };
        assert_eq!(name, "local");
        assert_eq!(url, None, "an omitted address is an attach");

        let Top::Mcp {
            command: McpCommand::Add { url, .. },
        } = parse(&["mcp", "add", "docs", "https://docs.example.com/mcp"])
        else {
            panic!("`mcp add <name> <url>` parses");
        };
        assert_eq!(url.as_deref(), Some("https://docs.example.com/mcp"));

        // The help says what an omitted address attaches, and who may do it.
        let mut cli = Cli::command();
        let mcp = cli.find_subcommand_mut("mcp").expect("an mcp command");
        let add = mcp.find_subcommand_mut("add").expect("an mcp add command");
        let help = add
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for stated in [
            "omit it to attach the Space credential",
            "package's existing stdio server of this name",
            "only the Admin may do that",
            "asked for when the environment carries none",
        ] {
            assert!(
                help.contains(stated),
                "`mcp add --help` does not state {stated:?}:\n{help}"
            );
        }
    }

    #[test]
    fn an_existing_mcp_server_is_matched_by_name_and_address() {
        let server = Id::new();
        let list = json!([
            {"server": Id::new(), "name": "weather", "url": "https://mcp.example.com/mcp"},
            {"server": server, "name": "notes", "url": "http://127.0.0.1:9000/mcp"},
        ]);

        // The same name and address is the server the sign-in attaches to; the
        // command line's address is trimmed like the Space trims it.
        assert_eq!(
            existing_server(&list, "notes", "http://127.0.0.1:9000/mcp").unwrap(),
            Some(server)
        );
        assert_eq!(
            existing_server(&list, "notes", " http://127.0.0.1:9000/mcp ").unwrap(),
            Some(server)
        );

        // A name the Space does not hold starts a new server.
        assert_eq!(
            existing_server(&list, "docs", "http://127.0.0.1:9001/mcp").unwrap(),
            None
        );

        // A name held at another address is a refusal: the sign-in would
        // attach to a server the command did not name.
        let error = existing_server(&list, "weather", "https://other.example.com/mcp")
            .unwrap_err()
            .to_string();
        assert!(error.contains("already holds"), "{error}");
        assert!(error.contains("weather"), "{error}");
    }
}
