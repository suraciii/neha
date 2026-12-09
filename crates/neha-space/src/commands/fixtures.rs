//! Shared fixtures for command-handler tests.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, RuleEffect};
use neha::seq::Seq;
use serde_json::{Value, json};

use super::{CommandContext, GroupLocks, LoopCall, McpToolsCache, PendingSignIn};
use crate::blobs::Blobs;
use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::{CatalogConfig, SpaceConfig, Storage};
use crate::home::Home;
use crate::identity::{Account, Identity};
use crate::local::{LocalPluginRoot, LocalSandboxRoot};
use crate::runs::RunQueue;
use crate::secrets::Secrets;
use crate::server::{PairingAttempts, SessionAuthority, SpaceDirectory};
use crate::state::{AccessView, BotView, RuleView, SharedRuntime, State};
use crate::store::{AppendRequest, ProjectedStore, Store};

/// A Space's connections, opened in one temporary home.
///
/// The plugin commands read the record, the projection, the package
/// directory, and the Vault, so a focused test needs a Space's real
/// dependencies rather than a hand-built `CommandContext`.
pub(super) struct TestSpace {
    pub(super) home: Home,
    pub(super) local: LocalSandboxRoot,
    pub(super) local_plugins: LocalPluginRoot,
    pub(super) store: Arc<ProjectedStore>,
    pub(super) state: crate::state::SharedState,
    pub(super) runtime: SharedRuntime,
    pub(super) blobs: Blobs,
    pub(super) secrets: Secrets,
    pub(super) identity: Identity,
    pub(super) authority: Arc<dyn SessionAuthority>,
    pub(super) directory: Arc<dyn SpaceDirectory>,
    pub(super) space_id: String,
    pub(super) links: ComputerLinks,
    pub(super) screens: crate::screens::Screens,
    pub(super) presence: crate::presence::Presence,
    pub(super) pairings: tokio::sync::Mutex<PairingAttempts>,
    pub(super) approvals: tokio::sync::Mutex<()>,
    pub(super) groups: GroupLocks,
    pub(super) board_attachments: tokio::sync::Mutex<()>,
    pub(super) computer_assignments: tokio::sync::Mutex<()>,
    pub(super) management: tokio::sync::Mutex<()>,
    pub(super) provider_writes: tokio::sync::Mutex<()>,
    pub(super) provider_commit: tokio::sync::Mutex<()>,
    pub(super) library: tokio::sync::Mutex<()>,
    pub(super) mcp_tools: McpToolsCache,
    pub(super) roles: tokio::sync::Mutex<()>,
    pub(super) runs: RunQueue,
    pub(super) expiry: crate::expiry::Expiry,
    pub(super) standing: crate::standing::StandingControl,
    pub(super) events: tokio::sync::broadcast::Sender<Event>,
    pub(super) fanout: crate::server::FanoutRouter,
    pub(super) revocations: tokio::sync::broadcast::Sender<Id>,
    pub(super) catalog: CatalogStore,
    pub(super) config: SpaceConfig,
    pub(super) package_indexes: crate::package_index::PackageIndexCache,
    pub(super) signins: tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    pub(super) signin_start: tokio::sync::Mutex<()>,
    pub(super) oauth: crate::oauth::OAuthClient,
    pub(super) browser_origin: String,
    pub(super) quota_reservations: Arc<crate::billing::QuotaReservations>,
    // Dropped last: it holds the directories the rest of the Space uses.
    pub(super) _directory: tempfile::TempDir,
}

impl TestSpace {
    pub(super) async fn open() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let store = ProjectedStore::open(Arc::new(Store::open(&home).await.unwrap()))
            .await
            .unwrap();
        let state = store.shared_state();
        let runtime = SharedRuntime::default();
        store.add_commit_observer({
            let runtime = Arc::clone(&runtime);
            Arc::new(move |events| {
                if let Ok(mut runtime) = runtime.lock() {
                    runtime.observe_events(events);
                }
            })
        });
        let blobs = Blobs::open(&home, &Storage::Local).unwrap();
        let secrets = Secrets::load(&home, store.record(), store.space_scope().to_owned())
            .await
            .unwrap();
        let identity = Identity::open(&home).await.unwrap();
        let catalog = CatalogStore::open(
            &home,
            &CatalogConfig::default(),
            crate::config::SecurityPolicy::default(),
        );
        let local = LocalSandboxRoot::from_home(&home);
        let local_plugins = LocalPluginRoot::from_home(&home);
        let (events, _) = tokio::sync::broadcast::channel(8);
        let (revocations, _) = tokio::sync::broadcast::channel(8);

        Self {
            home,
            local,
            local_plugins,
            store,
            state,
            runtime,
            blobs,
            secrets,
            identity,
            authority: Arc::new(crate::server::test_support::TestSessionAuthority),
            directory: Arc::new(crate::server::test_support::TestSpaceDirectory),
            space_id: Id::new().to_string(),
            links: ComputerLinks::new(),
            screens: crate::screens::Screens::default(),
            presence: crate::presence::Presence::default(),
            pairings: tokio::sync::Mutex::new(PairingAttempts::default()),
            approvals: tokio::sync::Mutex::new(()),
            groups: GroupLocks::default(),
            board_attachments: tokio::sync::Mutex::new(()),
            computer_assignments: tokio::sync::Mutex::new(()),
            management: tokio::sync::Mutex::new(()),
            provider_writes: tokio::sync::Mutex::new(()),
            provider_commit: tokio::sync::Mutex::new(()),
            library: tokio::sync::Mutex::new(()),
            mcp_tools: McpToolsCache::default(),
            roles: tokio::sync::Mutex::new(()),
            runs: RunQueue::new(),
            expiry: crate::expiry::Expiry::with_clock(
                std::sync::Arc::new(crate::expiry::SystemClock),
                std::time::Duration::from_secs(30 * 60),
            ),
            standing: crate::standing::StandingControl::new(crate::config::LimitsConfig::default()),
            events,
            fanout: crate::server::FanoutRouter::default(),
            revocations,
            catalog,
            config: SpaceConfig::default(),
            package_indexes: crate::package_index::PackageIndexCache::default(),
            signins: tokio::sync::Mutex::new(HashMap::new()),
            signin_start: tokio::sync::Mutex::new(()),
            oauth: crate::oauth::OAuthClient::new(),
            browser_origin: "http://neha-test.localhost:8080".to_owned(),
            quota_reservations: Arc::new(crate::billing::QuotaReservations::default()),
            _directory: directory,
        }
    }

    async fn database(&self) -> sqlx::SqlitePool {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(self.home.db_path())
            .create_if_missing(false);
        sqlx::SqlitePool::connect_with(options).await.unwrap()
    }

    /// Makes auxiliary-secret reads and writes fail without losing their rows.
    pub(super) async fn block_secrets(&self) {
        let database = self.database().await;
        sqlx::query("ALTER TABLE space_secrets RENAME TO space_secrets_blocked")
            .execute(&database)
            .await
            .unwrap();
        database.close().await;
    }

    /// Restores auxiliary-secret access after a test failure injection.
    pub(super) async fn unblock_secrets(&self) {
        let database = self.database().await;
        sqlx::query("ALTER TABLE space_secrets_blocked RENAME TO space_secrets")
            .execute(&database)
            .await
            .unwrap();
        database.close().await;
    }

    /// Replaces one stored ciphertext with bytes that cannot be opened.
    pub(super) async fn corrupt_secret(&self, name: &str) {
        let database = self.database().await;
        sqlx::query("UPDATE space_secrets SET ciphertext = X'00' WHERE name = ?")
            .bind(name)
            .execute(&database)
            .await
            .unwrap();
        database.close().await;
    }

    pub(super) fn context(&self) -> CommandContext<'_> {
        CommandContext {
            models: None,
            quota_reservations: &self.quota_reservations,
            store: &self.store,
            state: &self.state,
            runtime: &self.runtime,
            config: &self.config,
            local_hosted: Some(&self.local),
            local_plugins: Some(&self.local_plugins),
            blobs: &self.blobs,
            secrets: &self.secrets,
            identity: &self.identity,
            links: &self.links,
            screens: &self.screens,
            presence: &self.presence,
            connection: Id::new(),
            pairings: &self.pairings,
            approvals: &self.approvals,
            groups: &self.groups,
            board_attachments: &self.board_attachments,
            computer_assignments: &self.computer_assignments,
            management: &self.management,
            management_held: false,
            provider_writes: &self.provider_writes,
            provider_commit: &self.provider_commit,
            workers: false,
            worker: None,
            library: &self.library,
            mcp_tools: &self.mcp_tools,
            roles: &self.roles,
            runs: &self.runs,
            expiry: self.expiry.clone(),
            standing: &self.standing,
            events: &self.events,
            revocations: &self.revocations,
            catalog: &self.catalog,
            plugin_indexes: &self.package_indexes,
            signins: &self.signins,
            signin_start: &self.signin_start,
            oauth: &self.oauth,
            browser_origin: self.browser_origin.clone(),
            authority: self.authority.as_ref(),
            directory: self.directory.as_ref(),
            space_id: &self.space_id,
        }
    }

    /// Returns this Space's context with no Hosted Computer backend: no worker
    /// runtime and no process-local sandbox, as a worker-backed Local Space
    /// started with `NEHA_WORKERS_DISABLED=true` runs.
    pub(super) fn context_without_hosted_backend(&self) -> CommandContext<'_> {
        CommandContext {
            local_hosted: None,
            ..self.context()
        }
    }

    /// Returns this Space's context with one Supervisor-backed worker runtime.
    pub(super) fn context_with_worker<'a>(
        &'a self,
        worker: &'a crate::workers::WorkerRuntime,
    ) -> CommandContext<'a> {
        CommandContext {
            local_hosted: None,
            workers: true,
            worker: Some(worker),
            ..self.context()
        }
    }

    /// Adds one active queued Run to Hot state without waking a pump.
    pub(super) fn queue_run_for_test(&self, bot: Id, chat: Id, acting: Id) -> Id {
        let run = Id::new();
        let event = Event {
            seq: Seq::from_i64(1).unwrap(),
            kind: neha::record::EventKind::RunQueued,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::from_microseconds(0).unwrap(),
            author: neha::record::Author::Bot(bot),
            acting: Some(acting),
            command: Some(Id::new()),
            data: serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
                "settles_command": false,
            }),
        };
        crate::state::apply_event::<State>(&mut self.state.write().unwrap(), &event)
            .expect("the test Run is valid");
        run
    }

    /// Issues one process-local Bot token for a command test.
    pub(super) fn issue_bot_token_for_test(&self, binding: crate::state::BotToken) -> String {
        self.runtime.lock().unwrap().issue_bot_token(binding)
    }

    /// Records the installation of one package and projects it.
    pub(super) async fn install_package(&self, admin: Id, name: &str) -> (Id, String) {
        let plugin = Id::new();
        let digest = "a".repeat(64);
        let draft = EventDraft::new(
            EventKind::PluginInstalled,
            Author::User(admin),
            json!({
                "plugin": plugin,
                "name": name,
                "version": "1.0.0",
                "digest": digest,
                "source": format!("https://example.com/acme/{name}@abc1234"),
                "servers": [],
                "skills": [],
            }),
        );
        self.store
            .append(AppendRequest::new(
                Id::new(),
                "install".to_owned(),
                vec![draft],
            ))
            .await
            .unwrap();

        (plugin, digest)
    }

    /// Records one command's events and result, and projects them, as the
    /// record would hold them after the handler wrote them.
    pub(super) async fn record(
        &self,
        command: Id,
        fingerprint: &str,
        drafts: Vec<EventDraft>,
        result: serde_json::Value,
    ) {
        self.record_with_vault(command, fingerprint, drafts, result, Vec::new())
            .await;
    }

    pub(super) async fn record_with_vault(
        &self,
        command: Id,
        fingerprint: &str,
        drafts: Vec<EventDraft>,
        result: serde_json::Value,
        vault_writes: Vec<crate::store::VaultValueWrite>,
    ) {
        let appended = self
            .store
            .append(
                AppendRequest::new(command, fingerprint.to_owned(), drafts)
                    .with_result(result)
                    .with_vault_writes(vault_writes),
            )
            .await
            .unwrap();
        assert!(!appended.existing);
    }

    /// Records one package that brought one MCP server, and projects it.
    pub(super) async fn install_package_with_server(
        &self,
        admin: Id,
        name: &str,
    ) -> (Id, String, Id) {
        let plugin = Id::new();
        let server = Id::new();
        let digest = "b".repeat(64);
        self.record(
            Id::new(),
            "install",
            vec![
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(admin),
                    json!({
                        "plugin": plugin,
                        "name": name,
                        "version": "1.0.0",
                        "digest": digest,
                        "source": format!("https://example.com/acme/{name}@abc1234"),
                        "servers": [server],
                        "skills": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(admin),
                    json!({
                        "server": server,
                        "name": format!("{name}-server"),
                        "url": "https://example.com/mcp",
                        "scope": "space",
                        "by": admin,
                        "plugin": plugin,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

        (plugin, digest, server)
    }

    /// Records one MCP server the Space connected, and projects it.
    pub(super) async fn connect_server(&self, admin: Id, name: &str, url: &str) -> Id {
        let server = Id::new();
        self.record(
            Id::new(),
            "connect",
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(admin),
                json!({
                    "server": server,
                    "name": name,
                    "url": url,
                    "scope": "space",
                    "by": admin,
                }),
            )],
            json!({}),
        )
        .await;

        server
    }
}

pub(super) fn account(is_admin: bool) -> Account {
    let role = if is_admin {
        neha::role::Role::Owner
    } else {
        neha::role::Role::Member
    };
    Account {
        id: Id::new(),
        display_name: if is_admin { "Admin" } else { "Eve" }.to_owned(),
        is_admin: role.administers(),
        role,
    }
}

/// Returns the error a plugin command was refused with; an `Outcome` has
/// no `Debug`, so `unwrap_err` cannot name one.
pub(super) fn refused<T>(outcome: Result<T, super::ApiError>) -> super::ApiError {
    match outcome {
        Ok(_) => panic!("the command must be refused"),
        Err(error) => error,
    }
}

/// One request the fake MCP server received: its JSON-RPC message and the
/// headers it was sent with.
#[derive(Clone)]
pub(super) struct Received {
    pub(super) message: Value,
    pub(super) headers: axum::http::HeaderMap,
}

/// The first value of one request header, under its canonical name.
pub(super) fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// How many values one request header carries.
pub(super) fn values(headers: &axum::http::HeaderMap, name: &str) -> usize {
    headers.get_all(name).iter().count()
}

/// Runs a fake MCP server on a loopback port, answering the handshake and
/// listing one tool, and returns its address and a log of what it was sent.
pub(super) async fn fake_mcp_server() -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<Received>>>,
    tokio::task::JoinHandle<()>,
) {
    fake_mcp_server_with_delay(None).await
}

/// The same server, answering after `delay`; a caller that needs another
/// command to run while this one waits names a delay.
pub(super) async fn fake_mcp_server_with_delay(
    delay: Option<std::time::Duration>,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<Received>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(Received {
                    message: message.clone(),
                    headers,
                });
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                match message["method"].as_str() {
                    Some("initialize") => Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .header("mcp-session-id", "session-1")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": message["id"],
                                "result": {
                                    "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "fake", "version": "1"},
                                },
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                    Some("tools/list") => Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": message["id"],
                                "result": {
                                    "tools": [{
                                        "name": "search",
                                        "description": "Search.",
                                        "inputSchema": {"type": "object"},
                                    }],
                                },
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                    _ => Response::builder().status(202).body(Body::empty()).unwrap(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), log, task)
}

/// Runs a fake MCP server whose tool call reports `message` as an error.
pub(super) async fn fake_mcp_error_server(
    message: String,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<Received>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    let app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| {
            let log = seen.clone();
            let message = message.clone();
            async move {
                let request: Value = serde_json::from_slice(&body).unwrap();
                log.lock().unwrap().push(Received {
                    message: request.clone(),
                    headers,
                });
                match request["method"].as_str() {
                    Some("initialize") => Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .header("mcp-session-id", "session-1")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": request["id"],
                                "result": {
                                    "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "fake", "version": "1"},
                                },
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                    Some("tools/list") => Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": request["id"],
                                "result": {
                                    "tools": [{
                                        "name": "search",
                                        "description": "Search.",
                                        "inputSchema": {"type": "object"},
                                    }],
                                },
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                    // The server's own error text: it can echo a secret an
                    // earlier action handed to the server.
                    Some("tools/call") => Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": request["id"],
                                "error": {"code": -32000, "message": message},
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                    _ => Response::builder().status(202).body(Body::empty()).unwrap(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), log, task)
}

/// Runs a fake authorization server token endpoint on a loopback port and
/// counts its requests.
pub(super) async fn fake_token_endpoint() -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use axum::Router;
    use axum::routing::post;

    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = requests.clone();
    let app = Router::new().route(
        "/token",
        post(move || {
            let counted = counted.clone();
            async move {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(json!({
                    "access_token": "cli-token",
                    "token_type": "Bearer",
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), requests, task)
}

pub(super) fn ask(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> RuleView {
    RuleView {
        rule: Id::new(),
        bot: Id::new(),
        user: Id::new(),
        effect: RuleEffect::Ask,
        tool: tool.to_owned(),
        command_prefix: command_prefix.map(ToOwned::to_owned),
        path_prefix: path_prefix.map(ToOwned::to_owned),
        server: None,
        skill: None,
        script: None,
        screen: false,
        app_computer: None,
        seq: Seq::from_i64(1).unwrap(),
    }
}

/// A resolved script call for rule-matching tests.
pub(super) fn resolved_script(skill: Id, script: &str) -> super::ScriptCall {
    super::ScriptCall {
        skill,
        name: script.to_owned(),
        sha256: "a".repeat(64),
    }
}

pub(super) fn call(tool: &str, arguments: serde_json::Value) -> LoopCall {
    LoopCall {
        call: "call-1".to_owned(),
        tool: tool.to_owned(),
        arguments,
        ..LoopCall::default()
    }
}

pub(super) fn access(full_access: bool, grants: &[&str]) -> crate::state::AccessView {
    crate::state::AccessView {
        full_access,
        grants: grants.iter().map(|grant| (*grant).to_owned()).collect(),
        cwd_writable: true,
    }
}

pub(super) fn bot_view() -> BotView {
    BotView {
        id: Id::new(),
        owner: Id::new(),
        access: neha::record::BotAccess::OwnerOnly,
        manage_bots: false,
        name: "Scout".to_owned(),
        instructions: None,
        computer: Id::new(),
        chat: Id::new(),
        created: neha::time::Timestamp::UNIX_EPOCH,
        full_access: false,
        grants: Vec::new(),
        thinking: None,
        model: None,
        model_name: None,
        skills: Vec::new(),
        mcps: Vec::new(),
        picture: None,
        response_mode: neha::surface::BotResponseMode::Mentions,
        usage: Default::default(),
    }
}

pub(super) fn run_view(access: Option<AccessView>) -> crate::state::RunView {
    crate::state::RunView {
        result: None,
        delivered: false,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        id: Id::new(),
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        command: Id::new(),
        settles_command: true,
        origin: neha::record::RunOrigin::User,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        budget_deadline: None,
        message: Id::new(),
        thread_id: None,
        seq: Seq::from_i64(1).unwrap(),
        started: Some(Seq::from_i64(2).unwrap()),
        started_at: Some(neha::time::Timestamp::UNIX_EPOCH),
        finished_at: None,
        status: crate::state::RunStatus::Running,
        reply: None,
        usage: None,
        usage_seq: Seq::ZERO,
        error: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: None,
        cwd_writable: false,
        once_grant: None,
        computer: None,
        access,
        steps: Vec::new(),
        actions: Vec::new(),
        plan: Vec::new(),
        waiting: None,
        allow_silent: false,
    }
}
