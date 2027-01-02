//! Shared fixtures for command-handler tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, RuleEffect};
use neha::seq::Seq;
use serde_json::json;

use super::{CommandContext, CommandContextBuilder, Locks, LoopCall, McpToolsCache};
use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::{
    CatalogConfig, DeploymentMode, LimitsConfig, SecurityPolicy, SpaceConfig, SpaceLimitCeilings,
    Storage,
};
use crate::home::{Home, HomeLock};
use crate::identity::PairingAttempts;
use crate::identity::{Account, Identity};
use crate::local::LocalSandboxRoot;
use crate::secrets::Secrets;
use crate::state::SharedRuntime;
use neha_blob::blobs::Blobs;
use neha_bot::automation::AutomationControl;
use neha_bot::expiry::Expiry;
use neha_bot::run::{RunDeps, RunQueue};
use neha_model_client::ModelClient;
use neha_record::state::{AccessView, BotView, RuleView, State};
use neha_record_sql::store::{AppendRequest, Store};

/// A Space's connections, opened in one temporary home.
///
/// The plugin commands read the record, the projection, the package
/// directory, and the Vault, so a focused test needs a Space's real
/// dependencies rather than a hand-built `CommandContext`.
pub(crate) struct TestSpace {
    pub(crate) home: Home,
    /// The raw Space record, for test hooks that act on the backend itself.
    pub(crate) record: Store,
    /// The same command authority the server and every Run pump hold.
    pub(crate) plane: Arc<crate::commands::plane::CommandPlane>,
    /// The plane's Hot state, for tests that inspect projections directly.
    pub(crate) state: neha_record::state::SharedState,
    /// The narrow handles a Run pump holds; they share the plane above.
    deps: Option<Arc<RunDeps>>,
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

impl Drop for TestSpace {
    fn drop(&mut self) {
        self.plane.runs.stop();
    }
}

/// Fluent builder for [`TestSpace`].
pub(crate) struct TestSpaceBuilder {
    authority: Arc<dyn crate::seam::SessionAuthority>,
    assist_timeout: Option<std::time::Duration>,
    clock: Arc<dyn neha_record::clock::Clock>,
    delegated_models: Option<Arc<dyn crate::seam::DelegatedModels>>,
    deployment_flags: Option<Arc<dyn crate::seam::DeploymentFlags>>,
    directory: Arc<dyn crate::seam::SpaceDirectory>,
    deployment: DeploymentMode,
    limits: LimitsConfig,
    ceilings: SpaceLimitCeilings,
    live_runs: bool,
    security: Option<SecurityPolicy>,
}

impl Default for TestSpaceBuilder {
    fn default() -> Self {
        Self {
            authority: Arc::new(crate::seam::test_support::TestSessionAuthority),
            assist_timeout: None,
            clock: Arc::new(crate::clock::SystemClock),
            delegated_models: None,
            deployment_flags: None,
            directory: Arc::new(crate::seam::test_support::TestSpaceDirectory),
            deployment: DeploymentMode::Local,
            limits: LimitsConfig::default(),
            ceilings: SpaceLimitCeilings::default(),
            live_runs: false,
            security: None,
        }
    }
}

impl TestSpaceBuilder {
    pub(crate) fn authority(mut self, authority: Arc<dyn crate::seam::SessionAuthority>) -> Self {
        self.authority = authority;
        self
    }

    /// Sets a custom clock on the Space's [`Expiry`] tracker.
    #[cfg(test)]
    pub(crate) fn clock(mut self, clock: Arc<dyn neha_record::clock::Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets a custom timeout on the shared assist helper so a test can prove
    /// silent fallback without waiting four seconds.
    #[cfg(test)]
    pub(crate) fn assist_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.assist_timeout = Some(timeout);
        self
    }

    /// Installs the Control Plane's Deployment Models seam so commands read
    /// the hosted Model catalog.
    #[cfg(test)]
    pub(crate) fn delegated_models(
        mut self,
        delegated: Arc<dyn crate::seam::DelegatedModels>,
    ) -> Self {
        self.delegated_models = Some(delegated);
        self
    }

    /// Installs a Deployment feature flag seam on both [`CommandPlane`] and
    /// [`TestSpace`] so runtime handlers and commands observe live ruleset
    /// updates.
    #[cfg(test)]
    pub(crate) fn deployment_flags(mut self, flags: Arc<dyn crate::seam::DeploymentFlags>) -> Self {
        self.deployment_flags = Some(flags);
        self
    }

    /// Installs a custom Control Plane Space directory seam.
    pub(crate) fn directory(mut self, directory: Arc<dyn crate::seam::SpaceDirectory>) -> Self {
        self.directory = directory;
        self
    }

    /// Sets the deployment mode (`Local`, `Standalone`, `Cluster`).
    pub(crate) fn deployment(mut self, deployment: DeploymentMode) -> Self {
        self.deployment = deployment;
        self
    }

    /// Applies custom [`LimitsConfig`] to both the Space config and
    /// [`AutomationControl`].
    #[cfg(test)]
    pub(crate) fn limits(mut self, limits: LimitsConfig) -> Self {
        self.limits = limits;
        self
    }

    /// Applies custom Operator ceilings to both the Space config and
    /// [`AutomationControl`].
    #[cfg(test)]
    pub(crate) fn ceilings(mut self, ceilings: SpaceLimitCeilings) -> Self {
        self.ceilings = ceilings;
        self
    }

    /// Leaves `plane.runs` unstopped so background Run pumps execute queued
    /// Runs. Only tests that wire a scripted/live model provider should opt in;
    /// providerless tests keep `plane.runs` stopped by default so queued Runs
    /// stay inspectable instead of racing background failure and eviction.
    #[cfg(test)]
    pub(crate) fn live_runs(mut self) -> Self {
        self.live_runs = true;
        self
    }

    /// Sets a custom [`SecurityPolicy`] on both the Space and its [`CommandPlane`].
    #[cfg(test)]
    pub(crate) fn security(mut self, security: SecurityPolicy) -> Self {
        self.security = Some(security);
        self
    }

    /// Opens the configured [`TestSpace`] in a fresh temporary home.
    pub(crate) async fn open(self) -> TestSpace {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        self.open_home(home, directory).await
    }

    /// Opens the configured [`TestSpace`] on an existing home, with `directory`
    /// kept alive until the fixture drops.
    pub(crate) async fn open_home(self, home: Home, directory: tempfile::TempDir) -> TestSpace {
        let Self {
            authority,
            assist_timeout,
            clock,
            delegated_models,
            deployment_flags,
            directory: directory_seam,
            deployment,
            limits,
            ceilings,
            live_runs,
            security,
        } = self;
        let home_lock = Arc::new(HomeLock::acquire(&home).unwrap());
        let record = Store::open_fast_for_test(&home).await.unwrap();
        let store = record.open_projected().await.unwrap();
        let state = store.shared_state();
        let runtime = SharedRuntime::default();
        let bot_runtime = Arc::new(Mutex::new(
            neha_bot::runtime::RuntimeEphemeralState::with_clock(Arc::clone(&clock)),
        ));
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
            Secrets::load_fast_for_test(&home, record.backend(), store.space_scope().to_owned())
                .await
                .unwrap(),
        );
        let identity = Identity::open_fast_for_test(&home).await.unwrap();
        let catalog = CatalogStore::open(
            home.root(),
            &CatalogConfig::default(),
            SecurityPolicy::default(),
        );
        let (events, _) = tokio::sync::broadcast::channel(8);
        crate::metrics::install_mcp_telemetry();
        let mut config = SpaceConfig {
            limits,
            ceilings,
            ..SpaceConfig::default()
        };
        if let Some(security) = security {
            config.policy.security = security;
        }
        let model = Arc::new(ModelClient::new(config.policy.security.clone()).unwrap());
        let ssh = neha_ssh::SshPool::new(
            secrets.clone(),
            neha_ssh::SshEgress::of(&config.policy.security),
        );
        let screens = Arc::new(crate::screens::Screens::with_state_and_clock(
            state.clone(),
            Arc::clone(&clock),
        ));
        screens.use_fast_timings_for_test();
        let links = Arc::new(ComputerLinks::with_clock(Arc::clone(&clock)));
        links.use_fast_timeouts_for_test();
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
            next_prompt: crate::commands::next_prompt::NextPromptCache::new(),
            identity,
            links,
            ssh,
            screens,
            presence: crate::presence::Presence::with_clock(Arc::clone(&clock)),
            pairings: tokio::sync::Mutex::new(PairingAttempts::default()),
            locks: Arc::new(Locks::default()),
            deployment,
            worker_runtime: None,
            compute_meter: None,
            mcp_tools: McpToolsCache::default(),
            runs: Arc::new(
                RunQueue::with_clock(Arc::clone(&clock))
                    .with_retry_delays(neha_bot::run::FAST_RETRY_DELAYS_FOR_TEST),
            ),
            temp_chat: Arc::new(crate::commands::bot_temp_chat_link::TempChatGuard::default()),
            expiry: Expiry::with_clock(clock, std::time::Duration::from_secs(30 * 60)),
            automation: Arc::new(AutomationControl::with_ceilings(limits, ceilings)),
            events,
            deferred_wake_changes: tokio::sync::broadcast::channel(128).0,
            fanout: Arc::new(crate::fanout::FanoutRouter::default()),
            catalog: Arc::new(catalog),
            package_indexes: crate::package_index::PackageIndexCache::default(),
            signins: tokio::sync::Mutex::new(HashMap::new()),
            oauth: crate::oauth::OAuthClient::new(),
            authority,
            directory: directory_seam,
            space_id: Id::new().to_string(),
            models: delegated_models,
            deployment_plugins: None,
            deployment_flags: deployment_flags.clone(),
            hosted_compute: None,
            quota_reservations: Arc::new(neha_record::billing::QuotaReservations::default()),
            unsynced_deployment: Arc::new(neha_record::billing::UnsyncedDeploymentFlag::new()),
            voice: Arc::new(crate::commands::plane::VoiceSessions::default()),
            browser_host: "neha-test.localhost".to_owned(),
            public_url: Some("http://neha-test.localhost:8080".to_owned()),
            external_origin: None,
            computer_updates: None,
        });
        if !live_runs {
            plane.runs.stop();
        }
        plane
            .automation
            .install_host(crate::commands::bot_ports::weak_plane_host(&plane));
        let deps = Arc::new(crate::commands::bot_ports::run_deps(
            &plane,
            model,
            home_lock,
            neha_computer::local::DEFAULT_TIMEOUT,
        ));
        TestSpace {
            home,
            record,
            state: plane.state.clone(),
            plane,
            deps: Some(deps),
            config,
            deployment_plugins: None,
            deployment_flags,
            _directory: directory,
        }
    }
}

impl TestSpace {
    pub(crate) fn builder() -> TestSpaceBuilder {
        TestSpaceBuilder::default()
    }

    pub(crate) async fn open() -> Self {
        Self::builder().open().await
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
        self.deps
            .as_ref()
            .expect("the test Space has run handles")
            .as_ref()
    }

    /// The shared handles a Run pump holds, for member-leave cleanup.
    pub(crate) fn run_deps_arc(&self) -> Arc<RunDeps> {
        Arc::clone(self.deps.as_ref().expect("the test Space has run handles"))
    }

    /// Starts this Space's context with the fixture's configuration, so a
    /// test replaces the handles it differs in before building it.
    pub(crate) fn context_builder(&self) -> CommandContextBuilder<'_> {
        self.plane
            .dispatch_context_builder(Id::new())
            .config(&self.config)
            .deployment_plugins(self.deployment_plugins.as_ref())
            .deployment_flags(self.deployment_flags.as_ref())
    }

    /// Returns this Space's context, with the fixture's configuration.
    pub(crate) fn context(&self) -> CommandContext<'_> {
        self.context_builder().build()
    }

    /// Returns this Space's context as one deployment mode, with the fixture's
    /// configuration.
    pub(crate) fn context_in_deployment(
        &self,
        deployment: crate::config::DeploymentMode,
    ) -> CommandContext<'_> {
        self.context_builder().deployment(deployment).build()
    }

    /// Returns this Space's context with no Hosted Computer backend: no worker
    /// runtime and no process-local sandbox, as a worker-backed Local Space
    /// started with `NEHA_WORKERS_DISABLED=true` runs.
    pub(crate) fn context_without_hosted_backend(&self) -> CommandContext<'_> {
        self.context_builder()
            .local_hosted(None)
            .hosted(crate::computer::HostedBackend::Missing)
            .build()
    }

    /// Starts this Space's context with one Supervisor-backed worker runtime.
    pub(crate) fn context_with_worker_builder<'a>(
        &'a self,
        worker: &'a Arc<crate::workers::WorkerRuntime>,
    ) -> CommandContextBuilder<'a> {
        self.context_builder()
            .local_hosted(None)
            .hosted(crate::computer::HostedBackend::Worker)
            .worker(Some(worker))
    }

    /// Returns this Space's context with one Supervisor-backed worker runtime.
    pub(crate) fn context_with_worker<'a>(
        &'a self,
        worker: &'a Arc<crate::workers::WorkerRuntime>,
    ) -> CommandContext<'a> {
        self.context_with_worker_builder(worker).build()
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
    pub(crate) fn issue_bot_token_for_test(
        &self,
        mut binding: neha_record::state::BotToken,
    ) -> String {
        if binding.space_id.is_empty() {
            binding.space_id = self.plane.space_id.clone();
        }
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

    pub(crate) async fn record_as(
        &self,
        actor: Id,
        command: Id,
        fingerprint: &str,
        drafts: Vec<EventDraft>,
        result: serde_json::Value,
    ) {
        let appended = self
            .plane
            .store
            .append(
                AppendRequest::new(command, fingerprint.to_owned(), drafts)
                    .with_actor(actor)
                    .with_result(result),
            )
            .await
            .unwrap();
        assert!(!appended.existing);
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

pub(crate) use neha_mcp::test_support::ReceivedRequest as Received;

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
    let mut builder = neha_mcp::test_support::FakeMcpServer::builder()
        .server_name("fake")
        .tools(vec![json!({
            "name": "search",
            "description": "Search.",
            "inputSchema": {"type": "object"},
        })]);
    if let Some(delay) = delay {
        builder = builder.delay(delay);
    }
    let server = builder.start().await;
    let url = server.url().to_owned();
    let log = server.requests_arc();
    (url, log, server.into_task())
}

/// Runs a fake MCP server whose tool call reports `message` as an error.
pub(crate) async fn fake_mcp_error_server(
    message: String,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<Received>>>,
    tokio::task::JoinHandle<()>,
) {
    let server = neha_mcp::test_support::FakeMcpServer::builder()
        .server_name("fake")
        .tools(vec![json!({
            "name": "search",
            "description": "Search.",
            "inputSchema": {"type": "object"},
        })])
        .on_tool_call(move |_| {
            json!({
                "error": {"code": -32000, "message": message},
            })
        })
        .start()
        .await;
    let url = server.url().to_owned();
    let log = server.requests_arc();
    (url, log, server.into_task())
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
        working_dir: None,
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
        queued_at: None,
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
        origin_automation: None,
        automation: None,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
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
