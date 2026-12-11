//! The `neha mcp` command family.

use std::io::IsTerminal as _;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::{McpScope, McpTransport};
use neha::surface::{CommandCall, McpAdd};
use neha_space::commands::responses::{
    McpAddResult, McpConnectionReason, McpRemoveResult, McpServer,
};

use super::escape_text;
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
                    let result: McpAddResult =
                        client::command_typed(&credential, CommandCall::McpAdd(arguments)).await?;
                    for line in mcp_add_lines(&result)? {
                        println!("{line}");
                    }
                }
                McpAddPlan::Probe(arguments) => {
                    // A Member may attach a personal credential to an existing
                    // Space server, but an anonymous Space-scoped probe would
                    // be refused before the server is found. Look first so the
                    // existing-server paths never depend on that probe.
                    let list: Vec<McpServer> =
                        client::command_typed(&credential, CommandCall::McpList).await?;
                    match existing_mcp_add(&list, &name, &url)? {
                        ExistingMcpAdd::Connected(row) | ExistingMcpAdd::Keep(row) => {
                            for line in mcp_existing_lines(row) {
                                println!("{line}");
                            }
                        }
                        ExistingMcpAdd::SignIn(server) => {
                            mcp_sign_in(&credential, &name, &url, scope, Some(server)).await?;
                        }
                        ExistingMcpAdd::Probe => {
                            let probe: McpAddResult =
                                client::command_typed(&credential, CommandCall::McpAdd(arguments))
                                    .await?;
                            match anonymous_mcp_add(&probe) {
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
            let list: Vec<McpServer> =
                client::command_typed(&credential, CommandCall::McpList).await?;
            for row in mcp_rows(&list) {
                println!("{row}");
            }
        }
        McpCommand::Remove { server } => {
            let result: McpRemoveResult =
                client::command_typed(&credential, CommandCall::McpRemove { server }).await?;
            for line in mcp_remove_lines(&result) {
                println!("{line}");
            }
        }
    }

    Ok(())
}

/// The lines `neha mcp remove` prints: the removal, and the cleanup its answer
/// still owes or has finished.
fn mcp_remove_lines(result: &McpRemoveResult) -> Vec<String> {
    vec![format!("Removed MCP server {}.", result.name)]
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
fn anonymous_mcp_add(result: &McpAddResult) -> AnonymousMcpAdd {
    let (connected, reason) = match result {
        McpAddResult::Server {
            connected, reason, ..
        } => (*connected, reason.as_deref()),
        McpAddResult::Probe { connected, reason } => (*connected, reason.as_deref()),
    };
    if connected {
        return AnonymousMcpAdd::Connected;
    }
    if reason == Some("auth_required") {
        return AnonymousMcpAdd::SignIn;
    }
    AnonymousMcpAdd::Keep
}

/// What a tokenless HTTP add does when the Space already lists the server.
#[derive(Debug, PartialEq)]
enum ExistingMcpAdd<'a> {
    /// The registered server is connected; print it without a probe or sign-in.
    Connected(&'a McpServer),
    /// The registered server cannot connect but did not refuse a credential;
    /// keep it and print its state without starting OAuth.
    Keep(&'a McpServer),
    /// The registered server needs the caller's own credential; carry the id
    /// from this listing so sign-in cannot switch to a replacement server.
    SignIn(Id),
    /// No server has this name and address, so probe the endpoint first.
    Probe,
}

/// Classifies the pre-probe `mcp_list` answer for a tokenless HTTP add.
fn existing_mcp_add<'a>(
    list: &'a [McpServer],
    name: &str,
    url: &str,
) -> Result<ExistingMcpAdd<'a>> {
    let Some(row) = existing_server_row(list, name, url)? else {
        return Ok(ExistingMcpAdd::Probe);
    };
    if row.connected {
        return Ok(ExistingMcpAdd::Connected(row));
    }
    if row.reason == Some(McpConnectionReason::AuthRequired) {
        return Ok(ExistingMcpAdd::SignIn(row.server));
    }

    Ok(ExistingMcpAdd::Keep(row))
}

/// The two lines `neha mcp add` prints for a registered server.
fn mcp_add_lines(result: &McpAddResult) -> Result<Vec<String>> {
    let McpAddResult::Server {
        server,
        name,
        url,
        scope,
        user,
        connected,
        ..
    } = result
    else {
        bail!("the Space answered a probe, not a registered server");
    };
    // A stdio server has no address: the answer carries an explicit null, and
    // an answer that predates the field may carry an empty string. Both mean
    // the credential was attached to an existing server, not that a new one
    // was added.
    let url = url.as_deref().filter(|url| !url.is_empty());
    let mut lines = if let Some(url) = url {
        vec![format!("Added MCP server {server} ({name}) at {url}.")]
    } else {
        vec![format!(
            "Attached the Space credential to MCP server {server} ({name})."
        )]
    };
    lines.push(format!(
        "  scope: {}; {}",
        mcp_scope_text(*scope, *user),
        if *connected {
            "connected"
        } else {
            "not connected"
        }
    ));

    Ok(lines)
}

/// The two lines a duplicate public registration prints for the server already
/// in the Space.
fn mcp_existing_lines(result: &McpServer) -> Vec<String> {
    vec![
        format!(
            "MCP server {} ({}) is already registered at {}.",
            result.server,
            result.name,
            result.url.as_deref().unwrap_or_default()
        ),
        format!(
            "  scope: {}; {}",
            mcp_scope_label(result),
            mcp_connection_label(result)
        ),
    ]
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
    match client::command_typed::<McpAddResult>(credential, CommandCall::McpAdd(arguments)).await {
        Ok(result) => {
            for line in mcp_add_lines(&result)? {
                println!("{line}");
            }
        }
        Err(error) => {
            let list: Vec<McpServer> =
                client::command_typed(credential, CommandCall::McpList).await?;
            let Some(row) = existing_server_row(&list, name, url)? else {
                return Err(error);
            };
            for line in mcp_existing_lines(row) {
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
    let list: Vec<McpServer> =
        sign_in::sign_in_command(credential, deadline, CommandCall::McpList).await?;
    existing_server(&list, name, url)
}

/// Reads the server a `mcp_list` answer holds under `name`.
fn existing_server_row<'a>(
    list: &'a [McpServer],
    name: &str,
    url: &str,
) -> Result<Option<&'a McpServer>> {
    let Some(row) = list.iter().find(|row| row.name == name) else {
        return Ok(None);
    };
    if row.url.as_deref() != Some(url.trim()) {
        bail!("the Space already holds an MCP server named {name:?} at another address");
    }
    Ok(Some(row))
}

/// Reads the identifier of the server a `mcp_list` answer holds under `name`.
fn existing_server(list: &[McpServer], name: &str, url: &str) -> Result<Option<Id>> {
    Ok(existing_server_row(list, name, url)?.map(|row| row.server))
}

/// One row per MCP server: server, name, scope, who connected it, how the
/// Space reaches it, and connection state.
fn mcp_rows(list: &[McpServer]) -> Vec<String> {
    list.iter().map(mcp_row).collect()
}

/// Formats one MCP server as a single line.
fn mcp_row(server: &McpServer) -> String {
    format!(
        "{}  {}  {}  by {}  {}  {}",
        server.server,
        server.name,
        mcp_scope_label(server),
        server.by,
        mcp_reach_label(server),
        mcp_connection_label(server)
    )
}

/// The way one MCP server view is reached: an HTTP server's address, or a
/// stdio server's transport and command line.
///
/// Every field the package supplies is escaped: a command, an argument, or an
/// address may hold a newline or a terminal escape, and the row must stay one
/// line the reader's terminal cannot rewrite.
pub(super) fn mcp_reach_label(server: &McpServer) -> String {
    if server.transport != Some(McpTransport::Stdio) {
        return escape_text(server.url.as_deref().unwrap_or_default());
    }
    let mut line = String::from("stdio");
    if let Some(command) = server.command.as_deref() {
        line.push(' ');
        line.push_str(&escape_text(command));
    }
    if let Some(arguments) = server.args.as_ref() {
        for argument in arguments {
            line.push(' ');
            line.push_str(&escape_text(argument));
        }
    }
    line
}

/// The scope of one MCP server view: the Space, or the User who connected it.
fn mcp_scope_label(server: &McpServer) -> String {
    mcp_scope_text(server.scope, server.user)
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
fn mcp_connection_label(server: &McpServer) -> &'static str {
    if server.connected {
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
    use neha::record::{McpScope, McpTransport};
    use neha::surface::{McpAdd, McpSignInStart};
    use neha_space::commands::responses::{
        McpAddResult, McpConnectionReason, McpRemoveResult, McpServer,
    };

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

    /// One MCP server with every field a row reads, in the HTTP state.
    fn server(name: &str) -> McpServer {
        McpServer {
            server: Id::new(),
            name: name.to_owned(),
            transport: Some(McpTransport::StreamableHttp),
            url: Some("https://mcp.example.com/mcp".to_owned()),
            command: None,
            args: None,
            env: None,
            cwd: None,
            data_cwd: None,
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            by_name: "Ada".to_owned(),
            plugin: None,
            connected: true,
            credential: None,
            reason: None,
        }
    }

    /// One anonymous `mcp add` answer for a registered server.
    fn added(name: &str, connected: bool, reason: Option<&str>) -> McpAddResult {
        McpAddResult::Server {
            server: Id::new(),
            name: name.to_owned(),
            url: Some("https://mcp.example.com/mcp".to_owned()),
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            connected,
            reason: reason.map(str::to_owned),
        }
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
        let public = server("weather");
        let public_id = public.server;
        let public_by = public.by;
        let mut local = server("notes");
        let local_id = local.server;
        local.by = public_by;
        local.transport = Some(McpTransport::Stdio);
        local.url = None;
        local.command = Some("./bin/notes".to_owned());
        local.args = Some(vec![
            "--root".to_owned(),
            "${PLUGIN_DATA}".to_owned(),
            "--label".to_owned(),
            "My notes".to_owned(),
        ]);
        local.connected = false;
        let mut mine = server("mine");
        let mine_id = mine.server;
        let user = Id::new();
        mine.url = Some("http://127.0.0.1:9000/mcp".to_owned());
        mine.scope = McpScope::User;
        mine.user = Some(user);
        mine.by = user;
        mine.connected = false;
        assert_eq!(
            mcp_rows(&[public, local, mine]),
            vec![
                format!(
                    "{public_id}  weather  space  by {public_by}  https://mcp.example.com/mcp  connected"
                ),
                format!(
                    "{local_id}  notes  space  by {public_by}  stdio ./bin/notes --root ${{PLUGIN_DATA}} --label My notes  not connected"
                ),
                format!(
                    "{mine_id}  mine  user {user}  by {user}  http://127.0.0.1:9000/mcp  not connected"
                ),
            ]
        );
        // A row written before the transport was named still reads as an
        // address, and a stdio row without arguments prints its command alone.
        let mut bare = server("bare");
        bare.server = public_id;
        bare.transport = None;
        bare.url = Some("https://x/".to_owned());
        bare.by = public_by;
        assert_eq!(
            mcp_row(&bare),
            format!("{public_id}  bare  space  by {public_by}  https://x/  connected")
        );
        let mut solo = server("solo");
        solo.server = local_id;
        solo.by = public_by;
        solo.transport = Some(McpTransport::Stdio);
        solo.url = None;
        solo.command = Some("./bin/solo".to_owned());
        assert_eq!(
            mcp_row(&solo),
            format!("{local_id}  solo  space  by {public_by}  stdio ./bin/solo  connected")
        );
        assert_eq!(mcp_rows(&[]), Vec::<String>::new());
    }

    #[test]
    fn mcp_rows_escape_the_package_controlled_reach_fields() {
        let mut notes = server("notes");
        notes.server = Id::new();
        notes.transport = Some(McpTransport::Stdio);
        notes.url = None;
        notes.command = Some("./bin/no\ntes".to_owned());
        notes.args = Some(vec![
            "--title".to_owned(),
            "a\nb\u{001b}[2Jc\\d".to_owned(),
            "\u{0007}bell".to_owned(),
        ]);
        notes.by = Id::new();
        let notes_id = notes.server;
        let row = mcp_row(&notes);
        assert_eq!(
            row,
            format!(
                "{notes_id}  notes  space  by {}  stdio ./bin/no\\ntes --title a\\nb\\u{{001b}}[2Jc\\\\d \\u{{0007}}bell  connected",
                notes.by
            )
        );
        assert!(
            row.chars().all(|ch| !ch.is_control()),
            "no raw control character reaches the terminal: {row:?}"
        );

        // An address is package data too, and an ordinary one is unchanged.
        let mut web = server("web");
        web.server = Id::new();
        web.url = Some("https://x/\u{001b}[2J\\".to_owned());
        let web_id = web.server;
        assert_eq!(
            mcp_row(&web),
            format!(
                "{web_id}  web  space  by {}  https://x/\\u{{001b}}[2J\\\\  connected",
                web.by
            )
        );
        let mut docs = server("docs");
        docs.url = Some("https://x/mcp".to_owned());
        let docs_id = docs.server;
        assert_eq!(
            mcp_row(&docs),
            format!(
                "{docs_id}  docs  space  by {}  https://x/mcp  connected",
                docs.by
            )
        );
    }

    #[test]
    fn an_mcp_removal_reports_the_removed_server() {
        assert_eq!(
            mcp_remove_lines(&McpRemoveResult {
                server: Id::new(),
                name: "weather".to_owned(),
                user: Id::new(),
            }),
            vec!["Removed MCP server weather.".to_owned()]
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
    }

    #[test]
    fn an_anonymous_mcp_add_that_connects_prints_the_added_lines() {
        let user = Id::new();
        let result = McpAddResult::Server {
            server: Id::new(),
            name: "context7".to_owned(),
            url: Some("https://mcp.example.com/mcp".to_owned()),
            scope: McpScope::User,
            user: Some(user),
            by: user,
            connected: true,
            reason: None,
        };
        let McpAddResult::Server { server, .. } = result else {
            unreachable!()
        };

        assert_eq!(
            anonymous_mcp_add(&McpAddResult::Probe {
                connected: true,
                reason: None,
            }),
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
        let result = McpAddResult::Probe {
            connected: false,
            reason: Some("auth_required".to_owned()),
        };
        assert_eq!(anonymous_mcp_add(&result), AnonymousMcpAdd::SignIn);
    }

    #[test]
    fn an_anonymous_mcp_add_that_cannot_connect_still_registers() {
        for reason in ["unreachable", "failed"] {
            assert_eq!(
                anonymous_mcp_add(&McpAddResult::Probe {
                    connected: false,
                    reason: Some(reason.to_owned()),
                }),
                AnonymousMcpAdd::Keep,
                "{reason} still registers the server for a later retry"
            );
            let result = added("broken", false, Some(reason));
            assert_eq!(
                mcp_add_lines(&result).unwrap(),
                vec![
                    format!(
                        "Added MCP server {} (broken) at https://mcp.example.com/mcp.",
                        match &result {
                            McpAddResult::Server { server, .. } => *server,
                            McpAddResult::Probe { .. } => unreachable!(),
                        }
                    ),
                    "  scope: space; not connected".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn an_existing_public_server_is_reported_without_a_sign_in() {
        let public = server("context7");
        let public_id = public.server;
        let list = vec![public];
        let row = existing_server_row(&list, "context7", "https://mcp.example.com/mcp")
            .unwrap()
            .expect("the public server is already registered");
        assert_eq!(
            existing_mcp_add(&list, "context7", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::Connected(row)
        );
        assert_eq!(
            mcp_existing_lines(row),
            vec![
                format!(
                    "MCP server {public_id} (context7) is already registered at https://mcp.example.com/mcp."
                ),
                "  scope: space; connected".to_owned(),
            ]
        );
    }

    #[test]
    fn an_existing_auth_required_server_keeps_its_identity_through_sign_in() {
        let mut private = server("private");
        private.connected = false;
        private.reason = Some(McpConnectionReason::AuthRequired);
        let server_id = private.server;
        let list = vec![private];

        assert_eq!(
            existing_mcp_add(&list, "private", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::SignIn(server_id)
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
                Some(server_id),
            ),
            McpSignInStart {
                server: Some(server_id),
                name: None,
                url: None,
                scope: None,
                redirect_uri: Some(redirect.to_owned()),
            }
        );
    }

    #[test]
    fn an_existing_unreachable_server_is_reported_without_a_sign_in() {
        for reason in [
            McpConnectionReason::Unreachable,
            McpConnectionReason::Failed,
        ] {
            let mut broken = server("broken");
            broken.connected = false;
            broken.reason = Some(reason);
            let broken_id = broken.server;
            let list = vec![broken];
            let row = existing_server_row(&list, "broken", "https://mcp.example.com/mcp")
                .unwrap()
                .expect("the unconnected server is already registered");

            assert_eq!(
                existing_mcp_add(&list, "broken", "https://mcp.example.com/mcp").unwrap(),
                ExistingMcpAdd::Keep(row),
                "{reason:?} must not start OAuth"
            );
            assert_eq!(
                mcp_existing_lines(row),
                vec![
                    format!(
                        "MCP server {broken_id} (broken) is already registered at https://mcp.example.com/mcp."
                    ),
                    "  scope: space; not connected".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn a_new_server_is_probed_only_after_the_list_misses() {
        let list = vec![server("other")];
        assert_eq!(
            existing_mcp_add(&list, "context7", "https://mcp.example.com/mcp").unwrap(),
            ExistingMcpAdd::Probe
        );
    }

    #[test]
    fn an_mcp_add_keeps_the_stdio_attach_lines() {
        let result = McpAddResult::Server {
            server: Id::new(),
            name: "local".to_owned(),
            url: None,
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            connected: true,
            reason: None,
        };
        let McpAddResult::Server { server, .. } = result else {
            unreachable!()
        };
        assert_eq!(
            mcp_add_lines(&result).unwrap(),
            vec![
                format!("Attached the Space credential to MCP server {server} (local)."),
                "  scope: space; connected".to_owned(),
            ]
        );
    }

    #[test]
    fn a_stdio_add_answer_is_not_mistaken_for_a_probe() {
        // The Space answers a credential attach with the existing stdio
        // server's identity and `"url": null`; reading that answer as a typed
        // server is what keeps `neha mcp add` out of its probe error path.
        let server = Id::new();
        let by = Id::new();
        let result: McpAddResult = serde_json::from_value(serde_json::json!({
            "server": server,
            "name": "local",
            "url": null,
            "scope": "space",
            "user": by,
            "by": by,
            "connected": true,
        }))
        .expect("a stdio server answer has no address");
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
                "`mcp add --help` does not state {stated:?}:\\n{help}"
            );
        }
    }

    #[test]
    fn an_existing_mcp_server_is_matched_by_name_and_address() {
        let mut notes = server("notes");
        let notes_id = notes.server;
        notes.url = Some("http://127.0.0.1:9000/mcp".to_owned());
        let list = vec![server("weather"), notes];

        // The same name and address is the server the sign-in attaches to; the
        // command line's address is trimmed like the Space trims it.
        assert_eq!(
            existing_server(&list, "notes", "http://127.0.0.1:9000/mcp").unwrap(),
            Some(notes_id)
        );
        assert_eq!(
            existing_server(&list, "notes", " http://127.0.0.1:9000/mcp ").unwrap(),
            Some(notes_id)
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
