//! Shared fixtures for command-handler tests.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, RuleEffect};
use neha::seq::Seq;
use serde_json::{Value, json};

use super::{CommandContext, Locks, LoopCall, McpToolsCache};
use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::{
    CatalogConfig, DeploymentMode, LimitsConfig, SecurityPolicy, SpaceConfig, Storage,
};
use crate::home::{Home, HomeLock};
use crate::identity::PairingAttempts;
use crate::identity::{Account, Identity};
use crate::local::LocalSandboxRoot;
use crate::secrets::Secrets;
use crate::state::SharedRuntime;
use neha_blob::blobs::Blobs;
use neha_bot::automation::StandingControl;
use neha_bot::expiry::Expiry;
use neha_bot::run::{RunDeps, RunQueue};
use neha_model_client::ModelClient;
use neha_record::state::{AccessView, BotView, RuleView, State};
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};

/// A Space's connections, opened in one temporary home.
///
/// The plugin commands read the record, the projection, the package
/// directory, and the Vault, so a focused test needs a Space's real
/// dependencies rather than a hand-built `CommandContext`.
pub(crate) struct TestSpace {
    pub(crate) home: Home,
    /// The same command authority the server and every Run pump hold.
    pub(crate) plane: Arc<crate::commands::plane::CommandPlane>,
    /// The plane's Hot state, for tests that inspect projections directly.
    pub(crate) state: neha_record::state::SharedState,
    /// The narrow handles a Run pump holds; they share the plane above.
    deps: Option<RunDeps>,
    /// The configuration a command sees. The plane's copy stays the default so
    /// a Run pump's handles stay immutable; a test that changes the config
    /// changes this copy before invoking a handler through [`Self::context`].
    config: SpaceConfig,
    /// The Deployment plugin seam a command sees, when a test installs one.
    deployment_plugins: Option<Arc<dyn crate::seam::DeploymentPlugins>>,
    /// The Deployment feature flag seam a command sees, when a test installs one.
    deployment_flags: Option<Arc<dyn crate::seam::DeploymentFlags>>,
    // Dropped last: it holds the directories the rest of the Space uses.
    pub(crate) _directory: tempfile::TempDir,
}

impl TestSpace {
    pub(crate) async fn open() -> Self {
        Self::open_with(
            None,
            Arc::new(crate::seam::test_support::TestSessionAuthority),
            None,
            None,
        )
        .await
    }

    pub(crate) async fn open_with_authority(
        authority: Arc<dyn crate::seam::SessionAuthority>,
    ) -> Self {
        Self::open_with(None, authority, None, None).await
    }

    /// Opens a Space whose shared assist helper uses a custom timeout, so a
    /// command test can prove its silent fallback without waiting four seconds.
    #[cfg(test)]
    pub(crate) async fn open_with_assist_timeout(timeout: std::time::Duration) -> Self {
        Self::open_with(
            None,
            Arc::new(crate::seam::test_support::TestSessionAuthority),
            Some(timeout),
            None,
        )
        .await
    }

    /// Opens a Space under a Control Plane whose Deployment Models seam is
    /// present, so a command reads the hosted Model catalog.
    #[cfg(test)]
    pub(crate) async fn open_with_delegated_models(
        delegated: Arc<dyn crate::seam::DelegatedModels>,
    ) -> Self {
        Self::open_with(
            None,
            Arc::new(crate::seam::test_support::TestSessionAuthority),
            None,
            Some(delegated),
        )
        .await
    }

    /// Opens a Space in the given deployment with the given Control Plane
    /// directory seam.
    pub(crate) async fn open_with_directory(
        deployment: DeploymentMode,
        directory: Arc<dyn crate::seam::SpaceDirectory>,
    ) -> Self {
        Self::open_with_parts(
            None,
            Arc::new(crate::seam::test_support::TestSessionAuthority),
            None,
            None,
            directory,
            deployment,
            LimitsConfig::default(),
        )
        .await
    }

    /// Opens a Space with custom [`LimitsConfig`] applied to both the Space
    /// config and [`StandingControl`].
    #[cfg(test)]
    pub(crate) async fn open_with_limits(limits: LimitsConfig) -> Self {
        Self::open_with_parts(
            None,
            Arc::new(crate::seam::test_support::TestSessionAuthority),
            None,
            None,
            Arc::new(crate::seam::test_support::TestSpaceDirectory),
            DeploymentMode::Local,
            limits,
        )
        .await
    }

    async fn open_with(
        worker_runtime: Option<Arc<crate::workers::WorkerRuntime>>,
        authority: Arc<dyn crate::seam::SessionAuthority>,
        assist_timeout: Option<std::time::Duration>,
        delegated_models: Option<Arc<dyn crate::seam::DelegatedModels>>,
    ) -> Self {
        Self::open_with_parts(
            worker_runtime,
            authority,
            assist_timeout,
            delegated_models,
            Arc::new(crate::seam::test_support::TestSpaceDirectory),
            DeploymentMode::Local,
            LimitsConfig::default(),
        )
        .await
    }

    async fn open_with_parts(
        worker_runtime: Option<Arc<crate::workers::WorkerRuntime>>,
        authority: Arc<dyn crate::seam::SessionAuthority>,
        assist_timeout: Option<std::time::Duration>,
        delegated_models: Option<Arc<dyn crate::seam::DelegatedModels>>,
        directory_seam: Arc<dyn crate::seam::SpaceDirectory>,
        deployment: DeploymentMode,
        limits: LimitsConfig,
    ) -> Self {
        let hosted_workers = worker_runtime.is_some();
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let home_lock = Arc::new(HomeLock::acquire(&home).unwrap());
        let store = ProjectedStore::open(Arc::new(Store::open(&home).await.unwrap()))
            .await
            .unwrap();
        let state = store.shared_state();
        let runtime = SharedRuntime::default();
        let bot_runtime = neha_bot::runtime::SharedRuntime::default();
        let local_process_managers =
            Arc::new(crate::commands::bot_ports::SpaceProcessManagers::default());
        bot_runtime
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .process_sessions
            .set_manager_factory(Arc::clone(&local_process_managers)
                as Arc<dyn neha_bot::ports::BotProcessManagerFactory>);
        store.set_commit_reactor(crate::board::commit_reactor());
        store.add_commit_observer({
            let runtime = Arc::clone(&bot_runtime);
            Arc::new(move |events| {
                if let Ok(mut runtime) = runtime.lock() {
                    runtime.observe_events(events);
                }
            })
        });
        let blobs = Blobs::open(&home.blobs_dir(), &Storage::Local).unwrap();
        let secrets = Arc::new(
            Secrets::load(&home, store.record(), store.space_scope().to_owned())
                .await
                .unwrap(),
        );
        let identity = Identity::open(&home).await.unwrap();
        let catalog = CatalogStore::open(
            home.root(),
            &CatalogConfig::default(),
            SecurityPolicy::default(),
        );
        let (events, _) = tokio::sync::broadcast::channel(8);
        let (revocations, _) = tokio::sync::broadcast::channel(8);
        crate::metrics::install_mcp_telemetry();
        let config = SpaceConfig {
            limits,
            ..SpaceConfig::default()
        };
        let model = Arc::new(ModelClient::new(SecurityPolicy::default()).unwrap());
        let ssh = neha_ssh::SshPool::new(
            secrets.clone(),
            neha_ssh::SshEgress::of(&config.policy.security),
        );
        let screens = Arc::new(crate::screens::Screens::with_state(state.clone()));
        let plane = Arc::new(crate::commands::plane::CommandPlane {
            store,
            state,
            runtime,
            bot_runtime,
            local_process_managers,
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            config: Arc::new(config.clone()),
            model: Arc::clone(&model),
            file_quota: Arc::new(crate::commands::FileQuota::default()),
            local_hosted: Some(LocalSandboxRoot::from_home(&home)),
            blobs: Arc::new(blobs),
            secrets,
            channels: None,
            assist: match assist_timeout {
                Some(timeout) => {
                    crate::assist_llm::Assist::with_timeout(Arc::clone(&model), timeout)
                }
                None => crate::assist_llm::Assist::new(Arc::clone(&model)),
            },
            suggestions: crate::commands::suggestions::SuggestionCache::new(),
            digests: crate::commands::attention::DigestCache::new(),
            identity,
            links: Arc::new(if hosted_workers {
                ComputerLinks::with_hosted_workers()
            } else {
                ComputerLinks::new()
            }),
            ssh,
            screens,
            presence: crate::presence::Presence::default(),
            pairings: tokio::sync::Mutex::new(PairingAttempts::default()),
            locks: Arc::new(Locks::default()),
            deployment,
            worker_runtime,
            compute_meter: None,
            mcp_tools: McpToolsCache::default(),
            runs: Arc::new(RunQueue::new()),
            expiry: Expiry::with_clock(
                Arc::new(neha_record::clock::SystemClock),
                std::time::Duration::from_secs(30 * 60),
            ),
            standing: Arc::new(StandingControl::new(limits)),
            events,
            fanout: Arc::new(crate::fanout::FanoutRouter::default()),
            revocations,
            catalog: Arc::new(catalog),
            package_indexes: crate::package_index::PackageIndexCache::default(),
            signins: tokio::sync::Mutex::new(HashMap::new()),
            oauth: crate::oauth::OAuthClient::new(),
            authority,
            directory: directory_seam,
            space_id: Id::new().to_string(),
            models: delegated_models,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
            quota_reservations: Arc::new(neha_record::billing::QuotaReservations::default()),
            voice: Arc::new(crate::commands::plane::VoiceSessions::default()),
            browser_host: "neha-test.localhost".to_owned(),
            public_url: Some("http://neha-test.localhost:8080".to_owned()),
            external_origin: None,
            computer_updates: None,
        });
        plane
            .standing
            .install_host(crate::commands::bot_ports::weak_plane_host(&plane));
        let deps = crate::commands::bot_ports::run_deps(
            &plane,
            model,
            home_lock,
            neha_computer::local::DEFAULT_TIMEOUT,
        );
        Self {
            home,
            state: plane.state.clone(),
            plane,
            deps: Some(deps),
            config,
            deployment_plugins: None,
            deployment_flags: None,
            _directory: directory,
        }
    }

    async fn database(&self) -> sqlx::SqlitePool {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(self.home.db_path())
            .create_if_missing(false);
        sqlx::SqlitePool::connect_with(options).await.unwrap()
    }

    /// Replaces one stored ciphertext with bytes that cannot be opened.
    pub(crate) async fn corrupt_secret(&self, name: &str) {
        let database = self.database().await;
        sqlx::query("UPDATE space_secrets SET ciphertext = X'00' WHERE name = ?")
            .bind(name)
            .execute(&database)
            .await
            .unwrap();
        database.close().await;
    }

    /// The narrow handles a Run pump holds.
    pub(crate) fn deps(&self) -> &RunDeps {
        self.deps.as_ref().expect("the test Space has run handles")
    }

    /// Returns this Space's context, with the fixture's configuration.
    pub(crate) fn context(&self) -> CommandContext<'_> {
        CommandContext {
            config: &self.config,
            deployment_plugins: self.deployment_plugins.as_ref(),
            deployment_flags: self.deployment_flags.as_ref(),
            ..self.plane.context(Id::new())
        }
    }

    /// Returns this Space's context as one deployment mode, with the fixture's
    /// configuration.
    pub(crate) fn context_in_deployment(
        &self,
        deployment: crate::config::DeploymentMode,
    ) -> CommandContext<'_> {
        CommandContext {
            deployment,
            ..self.context()
        }
    }

    /// Returns this Space's context with no Hosted Computer backend: no worker
    /// runtime and no process-local sandbox, as a worker-backed Local Space
    /// started with `NEHA_WORKERS_DISABLED=true` runs.
    pub(crate) fn context_without_hosted_backend(&self) -> CommandContext<'_> {
        CommandContext {
            local_hosted: None,
            hosted: crate::computer::HostedBackend::Missing,
            ..self.context()
        }
    }

    /// Returns this Space's context with one Supervisor-backed worker runtime.
    pub(crate) fn context_with_worker<'a>(
        &'a self,
        worker: &'a crate::workers::WorkerRuntime,
    ) -> CommandContext<'a> {
        CommandContext {
            local_hosted: None,
            hosted: crate::computer::HostedBackend::Worker,
            worker: Some(worker),
            ..self.context()
        }
    }

    /// Replaces the plugin configuration before a handler reads it.
    pub(crate) fn set_plugins_config(&mut self, plugins: crate::config::PluginsConfig) {
        self.update_config(|config| config.plugins = plugins);
    }

    /// Installs the Deployment plugin seam a command reads.
    pub(crate) fn set_deployment_plugins(
        &mut self,
        plugins: Arc<dyn crate::seam::DeploymentPlugins>,
    ) {
        self.deployment_plugins = Some(plugins);
    }

    /// Installs the Deployment feature flag seam a command reads.
    pub(crate) fn set_deployment_flags(&mut self, flags: Arc<dyn crate::seam::DeploymentFlags>) {
        self.deployment_flags = Some(flags);
    }

    /// Replaces part of the Space configuration before a handler reads it.
    pub(crate) fn update_config(&mut self, update: impl FnOnce(&mut SpaceConfig)) {
        update(&mut self.config);
    }

    /// Adds one active queued Run to Hot state without waking a pump.
    pub(crate) fn queue_run_for_test(&self, bot: Id, chat: Id, acting: Id) -> Id {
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
        neha_record::state::apply_event::<State, neha_record::state::ColdStore>(
            &mut self.plane.state.write().unwrap(),
            &mut neha_record::state::ColdStore::complete(),
            &event,
        )
        .expect("the test Run is valid");
        run
    }

    /// Issues one process-local Bot token for a command test.
    pub(crate) fn issue_bot_token_for_test(&self, binding: neha_record::state::BotToken) -> String {
        self.plane
            .bot_runtime
            .lock()
            .unwrap()
            .issue_bot_token(binding)
    }

    /// Records the installation of one package and projects it.
    pub(crate) async fn install_package(&self, admin: Id, name: &str) -> (Id, String) {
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
        self.plane
            .store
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
    pub(crate) async fn record(
        &self,
        command: Id,
        fingerprint: &str,
        drafts: Vec<EventDraft>,
        result: serde_json::Value,
    ) {
        self.record_with_vault(command, fingerprint, drafts, result, Vec::new())
            .await;
    }

    /// Records one append and returns the events it committed, so a test can
    /// read the cursor of an event whose Hot row was evicted right after.
    pub(crate) async fn record_events(
        &self,
        command: Id,
        fingerprint: &str,
        drafts: Vec<EventDraft>,
        result: serde_json::Value,
    ) -> Vec<neha::record::Event> {
        let appended = self
            .plane
            .store
            .append(AppendRequest::new(command, fingerprint.to_owned(), drafts).with_result(result))
            .await
            .unwrap();
        assert!(!appended.existing);
        appended.events
    }

    pub(crate) async fn record_with_vault(
        &self,
        command: Id,
        fingerprint: &str,
        drafts: Vec<EventDraft>,
        result: serde_json::Value,
        vault_writes: Vec<neha_record_sql::store::VaultValueWrite>,
    ) {
        let appended = self
            .plane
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
    pub(crate) async fn install_package_with_server(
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
    pub(crate) async fn connect_server(&self, admin: Id, name: &str, url: &str) -> Id {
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

pub(crate) fn account(is_admin: bool) -> Account {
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
pub(crate) fn refused<T>(outcome: Result<T, super::ApiError>) -> super::ApiError {
    match outcome {
        Ok(_) => panic!("the command must be refused"),
        Err(error) => error,
    }
}

/// One request the fake MCP server received: its JSON-RPC message and the
/// headers it was sent with.
#[derive(Clone)]
pub(crate) struct Received {
    pub(crate) message: Value,
    pub(crate) headers: axum::http::HeaderMap,
}

/// The first value of one request header, under its canonical name.
pub(crate) fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// How many values one request header carries.
pub(crate) fn values(headers: &axum::http::HeaderMap, name: &str) -> usize {
    headers.get_all(name).iter().count()
}

/// Runs a fake MCP server on a loopback port, answering the handshake and
/// listing one tool, and returns its address and a log of what it was sent.
pub(crate) async fn fake_mcp_server() -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<Received>>>,
    tokio::task::JoinHandle<()>,
) {
    fake_mcp_server_with_delay(None).await
}

/// The same server, answering after `delay`; a caller that needs another
/// command to run while this one waits names a delay.
pub(crate) async fn fake_mcp_server_with_delay(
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
pub(crate) async fn fake_mcp_error_server(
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
pub(crate) async fn fake_token_endpoint() -> (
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

pub(crate) fn ask(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> RuleView {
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
        computer: None,
    }
}

/// A resolved script call for rule-matching tests.
pub(crate) fn resolved_script(skill: Id, script: &str) -> super::ScriptCall {
    super::ScriptCall {
        skill,
        name: script.to_owned(),
        sha256: "a".repeat(64),
    }
}

pub(crate) fn call(tool: &str, arguments: serde_json::Value) -> LoopCall {
    LoopCall {
        call: "call-1".to_owned(),
        tool: tool.to_owned(),
        arguments,
        ..LoopCall::default()
    }
}

pub(crate) fn access(full_access: bool, grants: &[&str]) -> neha_record::state::AccessView {
    neha_record::state::AccessView {
        full_access,
        grants: grants.iter().map(|grant| (*grant).to_owned()).collect(),
        read_grants: Vec::new(),
        cwd_writable: true,
        computers: Vec::new(),
    }
}

/// A private Chat must exist explicitly for a Run to use granted Computers.
pub(crate) fn private_chat(bot: &BotView) -> neha_record::state::ChatView {
    serde_json::from_value(serde_json::json!({
        "id": bot.chat, "owner": bot.owner, "bot": bot.id,
    }))
    .unwrap()
}

pub(crate) fn bot_view() -> BotView {
    BotView {
        workspace_dir: None,
        id: Id::new(),
        owner: Id::new(),
        owner_memory_count: None,
        uses_personal_model: None,
        access: neha::record::BotAccess::OwnerOnly,
        manage_bots: false,
        name: "Scout".to_owned(),
        description: None,
        starter_prompts: Vec::new(),
        instructions: None,
        computer: Id::new(),
        chat: Id::new(),
        created: neha::time::Timestamp::UNIX_EPOCH,
        full_access: false,
        grants: Vec::new(),
        read_grants: Vec::new(),
        thinking: None,
        model: None,
        model_name: None,
        skills: Vec::new(),
        mcps: Vec::new(),
        picture: None,
        response_mode: neha::surface::BotResponseMode::Mentions,
        usage: Default::default(),
        computer_access: Default::default(),
        granted_computers: Vec::new(),
    }
}

pub(crate) fn run_view(access: Option<AccessView>) -> neha_record::state::RunView {
    neha_record::state::RunView {
        cwd_configured: false,
        result: None,
        delivered: false,
        tainted: None,
        external_taint: None,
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
        origin_attended: false,
        origin_standing_work: None,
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
        status: neha_record::state::RunStatus::Running,
        reply: None,
        usage: None,
        usage_seq: Seq::ZERO,
        error: None,
        error_code: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: None,
        cwd_writable: false,
        once_grant: None,
        once_read_grant: None,
        computer: None,
        access,
        steps: Vec::new(),
        actions: Vec::new(),
        plan: Vec::new(),
        waiting: None,
        allow_silent: false,
        locale: None,
    }
}

/// A controllable Deployment plugin seam for command tests.
pub(crate) struct TestDeploymentPlugins {
    snapshot: std::sync::Mutex<crate::seam::DeploymentPluginSnapshot>,
}

impl TestDeploymentPlugins {
    /// Builds a seam that answers with one snapshot.
    pub(crate) fn new(snapshot: crate::seam::DeploymentPluginSnapshot) -> Self {
        Self {
            snapshot: std::sync::Mutex::new(snapshot),
        }
    }

    /// Replaces the snapshot later reads return.
    pub(crate) fn set(&self, snapshot: crate::seam::DeploymentPluginSnapshot) {
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = snapshot;
    }
}

impl crate::seam::DeploymentPlugins for TestDeploymentPlugins {
    fn snapshot<'a>(
        &'a self,
    ) -> crate::seam::BoxFuture<'a, Result<crate::seam::DeploymentPluginSnapshot, String>> {
        Box::pin(async move {
            Ok(self
                .snapshot
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone())
        })
    }
}
