//! Space startup, listener lifecycle, observability, and crash recovery.
//!
//! The module keeps the listener and recovery order in one place; the server
//! root owns the shared types and public entry-point re-exports.

use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(feature = "postgres")]
use std::time::Instant;

use axum::body::Body;
use axum::extract::{ConnectInfo, Path as AxumPath, State};
use axum::http::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use neha::id::Id;
use serde_json::json;

use crate::blobs::Blobs;
use crate::catalog::{CatalogCache, CatalogStore};
use crate::commands;
use crate::computer_link::ComputerLinks;
use crate::config::{Config, DeploymentMode, DeploymentPolicy, SecurityPolicy, Storage};
use crate::conversation::drafts::MessageDraft;
use crate::local::{LocalPluginRoot, LocalSandboxRoot};
use crate::model::ModelClient;
use crate::proxy::ProxyConfig;
use crate::runs::{RecoveryPlan, RunDeps, RunQueue, known_usage};
use crate::secrets::Secrets;
use crate::state::SharedRuntime;
use crate::store::{AppendRequest, ProjectedStore, Store, StoreError};
use crate::ticket::{self, PairLimiter};

use super::client::shell_recovery;
use super::sessions::logout_space;
use super::*;

#[cfg(feature = "postgres")]
type ClusterNodeHandle = Arc<crate::postgres::cluster::ClusterNode>;
#[cfg(not(feature = "postgres"))]
type ClusterNodeHandle = ();
#[cfg(feature = "postgres")]
type DatabaseSelection = Option<crate::postgres::Database>;
#[cfg(not(feature = "postgres"))]
type DatabaseSelection = Option<()>;

#[cfg(feature = "test-support")]
static FAIL_NEXT_OPEN: std::sync::LazyLock<Mutex<std::collections::HashSet<Id>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// Moves a Hosted Workspace written before one root per Computer into the
/// current layout.
///
/// An old record names `<home>/computers/<computer>/workspace`; its Hosted
/// Computer held one Bot. The new layout is
/// `<home>/workspaces/<computer>/<bot>`. The move is idempotent: the old path
/// is absent after the first start, and an existing new directory is never
/// overwritten. Hosted views always name the derived root, even when no old
/// directory exists.
/// Worker-backed deployments normalize the view paths but leave every file to
/// the Supervisor, including Workspaces left by an older process-local deployment.
pub(super) fn migrate_legacy_hosted_workspaces(
    home: &Home,
    state: &SpaceState,
    worker_backed: bool,
    space_id: Option<&str>,
) -> Result<HashMap<Id, PathBuf>, ServerError> {
    let workspaces = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .map(|computer| {
            let workspace = if worker_backed {
                PathBuf::from(crate::workers::workspace_path(space_id, computer.id))
            } else {
                home.workspace_dir(computer.id)
            };
            (computer.id, workspace)
        })
        .collect();

    if worker_backed {
        return Ok(workspaces);
    }

    let home_root = std::fs::canonicalize(home.root())?;
    let legacy_root = home_root.join("computers");
    let workspaces_root = home_root.join("workspaces");
    // The migration only touches the exact directories the old layout names.
    // A symlink anywhere on the path would make that name resolve elsewhere,
    // so every existing level must be a real directory under the home.
    if !is_real_directory(&legacy_root) || !is_real_directory(&workspaces_root) {
        return Ok(workspaces);
    }
    let computers: Vec<Id> = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .map(|computer| computer.id)
        .collect();
    for computer in computers {
        let source = legacy_root.join(computer.to_string());
        if !is_real_directory(&source) {
            continue;
        }
        let legacy = source.join("workspace");
        if !is_real_directory(&legacy) {
            continue;
        }
        let bots: Vec<Id> = state
            .bots
            .values()
            .filter(|bot| bot.computer == computer)
            .map(|bot| bot.id)
            .collect();
        // The old layout held one Bot per Hosted Computer. Anything else is
        // not ours to guess at; leave the files where they are.
        if bots.len() != 1 {
            continue;
        }
        let target_root = workspaces_root.join(computer.to_string());
        match std::fs::symlink_metadata(&target_root) {
            Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // The parent is a verified real directory, so this creates the
                // exact Computer root, not an alias to another one.
                std::fs::create_dir(&target_root)?;
            }
            Err(error) => return Err(ServerError::Io(error)),
        }
        let target = target_root.join(bots[0].to_string());
        if std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        std::fs::rename(&legacy, &target)?;
        let _ = std::fs::remove_dir(&source);
    }

    if is_real_directory(&legacy_root)
        && std::fs::read_dir(&legacy_root)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false)
    {
        let _ = std::fs::remove_dir(&legacy_root);
    }

    Ok(workspaces)
}

/// Where a Hosted Computer's Workspace lives in this process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HostedBackend {
    /// A Supervisor owns it in a Worker container; the Space only names the
    /// deployment-relative path it hands over.
    Worker,
    /// A sandbox in this process owns it under the Space home.
    Local,
    /// Neither is configured: the container backend is offline or absent and
    /// this deployment runs no process-local Hosted Computers.
    Missing,
}

/// Returns whether `path` is a directory and not a symlink.
fn is_real_directory(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| !metadata.file_type().is_symlink() && metadata.is_dir())
        .unwrap_or(false)
}

impl RunQueue {
    /// Wakes the Bot's pump, starting one when it is not running.
    ///
    /// The record already holds the run, so a lost wake-up, or a pump that
    /// ended after a store failure, is healed by the next wake or start.
    ///
    /// This is the original public entry point. The pump itself receives only
    /// the narrow run-dependency bundle.
    ///
    /// ```
    /// use neha::id::Id;
    /// use neha_space::runs::RunQueue;
    /// use neha_space::SpaceServer;
    /// use std::sync::Arc;
    ///
    /// let _: fn(&RunQueue, &Arc<SpaceServer>, Id) = RunQueue::enqueue;
    /// let _: fn(&RunQueue, &Arc<SpaceServer>) = RunQueue::wake_all;
    /// ```
    pub fn enqueue(&self, server: &Arc<SpaceServer>, bot: Id) {
        self.enqueue_deps(&server.run_deps(), bot);
    }

    /// Wakes every Bot that has a run waiting in the record.
    ///
    /// A start after a stop and a Computer connecting or leaving need it: the
    /// pumps then work the record in its own order, so no wake-up has to be
    /// remembered.
    pub fn wake_all(&self, server: &Arc<SpaceServer>) {
        self.wake_all_deps(&server.run_deps());
    }
}

/// Returns the `host[:port]` authority of one public origin.
fn authority_of(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Replays the record into a fresh projection and repairs what a crash left.
///
/// A start is the one place that may rewrite the projection, so the order is
/// the one the record depends on: replay, reconcile Board tasks, reconcile the
/// identity, move any Workspace written before one root per Computer existed,
/// then flush the invitation notices a crash left.
async fn replay_record(
    home: &Home,
    store: &ProjectedStore,
    runtime: &SharedRuntime,
    identity: &Identity,
    delegated: bool,
    hosted: HostedBackend,
    space_id: Option<&str>,
) -> Result<Option<Invite>, ServerError> {
    let recorded = {
        let shared = store.shared_state();
        let mut state = shared.write().map_err(|_| {
            ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
        })?;
        state.reconcile_board_tasks();
        state
            .users
            .iter()
            .map(|(id, user)| (*id, user.role))
            .collect()
    };
    reconcile_identity(identity, &recorded).await?;
    {
        let shared = store.shared_state();
        let state = shared.read().map_err(|_| {
            ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
        })?;
        let workspaces = hosted_workspace_overlay(home, &state, hosted, space_id)?;
        runtime
            .lock()
            .map_err(|_| {
                ServerError::Store(StoreError::Corrupt(
                    "the runtime state is locked".to_owned(),
                ))
            })?
            .hosted_workspaces = workspaces;
    }
    flush_invitation_notices(store, identity).await?;
    let invite = if delegated || identity.has_accounts().await? {
        None
    } else {
        Some(Invite::generate())
    };

    Ok(invite)
}

/// Builds the process-local Hosted Workspace overlay one start installs.
///
/// A deployment with neither a worker runtime nor a process-local sandbox has
/// no backend that holds a Hosted Computer's files. Its overlay stays empty so
/// no command can derive, clear, or delete a host directory that merely shares
/// the Computer identifier.
fn hosted_workspace_overlay(
    home: &Home,
    state: &SpaceState,
    hosted: HostedBackend,
    space_id: Option<&str>,
) -> Result<HashMap<Id, PathBuf>, ServerError> {
    match hosted {
        HostedBackend::Missing => Ok(HashMap::new()),
        HostedBackend::Worker => migrate_legacy_hosted_workspaces(home, state, true, space_id),
        HostedBackend::Local => migrate_legacy_hosted_workspaces(home, state, false, space_id),
    }
}

/// Opens the services a start needs once the record is readable.
///
/// The legacy import runs before any of them serve: a Space that starts with
/// unimported auxiliary state must say so, not silently serve half of it.
async fn open_services(
    home: &Home,
    store: &ProjectedStore,
    public_url: Option<&str>,
    shared: Option<&crate::hosting::SharedTransport>,
    security: SecurityPolicy,
) -> Result<(Secrets, Arc<crate::push::Push>, Arc<ModelClient>), ServerError> {
    let record = store.record();
    let secrets = Secrets::load(home, Arc::clone(&record), store.space_scope().to_owned()).await?;
    if let Err(error) = crate::legacy::import(home, &record, &secrets).await {
        if !store.legacy_import_done().await.unwrap_or(false) {
            secrets.mark_legacy_import_pending();
        }
        tracing::warn!(
            target: "neha::startup",
            event = "legacy.import_failed",
            error = %error,
            "legacy auxiliary state remains unresolved; repair or remove the named legacy files"
        );
    }
    warn_legacy_vault_files(home);
    let push_contact = public_url
        .map(str::to_owned)
        .unwrap_or_else(|| "mailto:neha@localhost".to_owned());
    let push = match shared {
        Some(shared) => {
            crate::push::Push::with_http(record, &secrets, push_contact, shared.push_http()).await
        }
        None => crate::push::Push::open(record, &secrets, push_contact).await,
    };
    let model = match shared {
        Some(shared) => shared.model_client(),
        None => Arc::new(ModelClient::new(security)?),
    };

    Ok((secrets, push, model))
}

impl SpaceServer {
    /// Opens a home and prepares its invitation when it has no account.
    pub async fn open(home: Home) -> Result<Self, ServerError> {
        Self::open_with(home, neha_computer::local::DEFAULT_TIMEOUT).await
    }

    async fn open_with(home: Home, tool_timeout: Duration) -> Result<Self, ServerError> {
        Self::open_with_ui(home, None, tool_timeout, None).await
    }

    /// Opens a home and serves the browser client from `ui`.
    async fn open_with_ui(
        home: Home,
        ui: Option<PathBuf>,
        tool_timeout: Duration,
        public_url: Option<String>,
    ) -> Result<Self, ServerError> {
        Self::open_with_ui_workers(
            home,
            ui,
            tool_timeout,
            public_url,
            crate::workers::WorkerConfig::from_env(),
        )
        .await
    }

    async fn open_with_ui_workers(
        home: Home,
        ui: Option<PathBuf>,
        tool_timeout: Duration,
        public_url: Option<String>,
        worker_config: Option<crate::workers::WorkerConfig>,
    ) -> Result<Self, ServerError> {
        let deployment = DeploymentMode::from_env()?;
        let proxy = ProxyConfig::from_env(deployment).map_err(ServerError::TrustedProxies)?;
        Self::open_with_ui_workers_with_clock(
            home,
            ui,
            tool_timeout,
            public_url,
            worker_config,
            proxy,
            Arc::new(crate::expiry::SystemClock),
            Box::new(crate::presence::SystemClock),
            super::AuthMode::Local,
            crate::config::PrivateRoots::default(),
        )
        .await
    }

    /// Opens a delegated Space under the Hosting process's Pod membership.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_delegated_with_cluster(
        home: Home,
        storage: Storage,
        ui: Option<PathBuf>,
        public_url: Option<String>,
        worker_config: Option<crate::workers::WorkerConfig>,
        proxy: ProxyConfig,
        space_id: String,
        auth: Arc<dyn super::DelegatedAuth>,
        directory: Arc<dyn super::SpaceDirectory>,
        models: Option<Arc<dyn super::DelegatedModels>>,
        cluster_node: Option<ClusterNodeHandle>,
        policy: DeploymentPolicy,
        shared: Arc<crate::hosting::SharedTransport>,
        private_roots: crate::config::PrivateRoots,
    ) -> Result<Self, ServerError> {
        let authority = public_url.as_deref().and_then(authority_of);
        let server = Self::open_with_ui_workers_with_clock_and_cluster(
            home,
            ui,
            neha_computer::local::DEFAULT_TIMEOUT,
            public_url,
            worker_config,
            proxy,
            Arc::new(crate::expiry::SystemClock),
            Box::new(crate::presence::SystemClock),
            super::AuthMode::Delegated {
                space_id,
                auth,
                directory,
                models,
            },
            policy,
            cluster_node,
            None,
            None,
            Some(storage),
            Some(shared),
            private_roots,
        )
        .await?;
        if let Some((parsed_space_id, delegated)) = server.auth_mode.delegated_models() {
            let store = server.store.record().clone();
            let delegated = Arc::clone(delegated);
            tokio::spawn(async move {
                crate::billing::reconcile_unsynced_deployment_usage(
                    &store,
                    &delegated,
                    parsed_space_id,
                )
                .await;
            });
        }
        let authority = authority.unwrap_or_else(|| server.browser_host.clone());
        let state_url = server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{authority}"));
        if let Ok(mut runtime) = server.runtime.lock() {
            runtime.url = Some(state_url);
        }
        *server
            .browser_authority
            .lock()
            .expect("browser authority lock") = Some(authority.clone());
        server.links.set_public_host(Some(authority));
        Ok(server)
    }

    /// Opens a delegated PostgreSQL Space without process-wide startup settings.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_delegated_with_cluster_for_test(
        home: Home,
        storage: Storage,
        ui: Option<PathBuf>,
        public_url: Option<String>,
        worker_config: Option<crate::workers::WorkerConfig>,
        proxy: ProxyConfig,
        space_id: String,
        auth: Arc<dyn super::DelegatedAuth>,
        directory: Arc<dyn super::SpaceDirectory>,
        models: Option<Arc<dyn super::DelegatedModels>>,
        cluster_node: Option<ClusterNodeHandle>,
        policy: DeploymentPolicy,
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        shared: Arc<crate::hosting::SharedTransport>,
        private_roots: crate::config::PrivateRoots,
    ) -> Result<Self, ServerError> {
        let space = space_id.parse::<Id>().map_err(|_| {
            ServerError::Config(crate::config::ConfigError::Invalid(
                "invalid Space id".to_owned(),
            ))
        })?;
        let pools = Arc::new(crate::postgres::PgPools {
            business: Arc::new(pool),
            control: Arc::new(control_pool),
        });
        Self::open_with_ui_workers_with_clock_and_cluster(
            home,
            ui,
            neha_computer::local::DEFAULT_TIMEOUT,
            public_url,
            worker_config,
            proxy,
            Arc::new(crate::expiry::SystemClock),
            Box::new(crate::presence::SystemClock),
            super::AuthMode::Delegated {
                space_id,
                auth,
                directory,
                models,
            },
            policy,
            cluster_node,
            Some(crate::postgres::Database::Postgres(pools)),
            Some(space),
            Some(storage),
            Some(shared),
            private_roots,
        )
        .await
    }

    /// Opens one independently owned PostgreSQL Space for multi-runtime tests.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub(crate) fn fail_next_open_for_test(space_id: Id) {
        FAIL_NEXT_OPEN
            .lock()
            .expect("activation failure injection")
            .insert(space_id);
    }

    /// Opens one independently owned PostgreSQL Space for multi-runtime tests.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub(crate) async fn open_postgres_for_test(
        home: Home,
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: Id,
    ) -> Result<Self, ServerError> {
        Self::open_postgres_for_test_with_clock(
            home,
            pool,
            control_pool,
            space_id,
            Arc::new(crate::expiry::SystemClock),
        )
        .await
    }

    /// Opens a PostgreSQL test runtime with an injected expiry clock.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub(crate) async fn open_postgres_for_test_with_clock(
        home: Home,
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: Id,
        clock: Arc<dyn crate::expiry::Clock>,
    ) -> Result<Self, ServerError> {
        let proxy = ProxyConfig::local_for_test();
        let pools = Arc::new(crate::postgres::PgPools {
            business: Arc::new(pool),
            control: Arc::new(control_pool),
        });
        Self::open_with_ui_workers_with_clock_and_cluster(
            home,
            None,
            neha_computer::local::DEFAULT_TIMEOUT,
            None,
            None,
            proxy.clone(),
            clock,
            Box::new(crate::presence::SystemClock),
            super::AuthMode::Local,
            Self::local_test_policy(proxy.deployment()),
            None,
            Some(crate::postgres::Database::Postgres(pools)),
            Some(space_id),
            None,
            None,
            crate::config::PrivateRoots::default(),
        )
        .await
    }

    /// The single-Space policy a test-only PostgreSQL open runs under.
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    fn local_test_policy(deployment: DeploymentMode) -> DeploymentPolicy {
        DeploymentPolicy::resolve(deployment, false, None, false, false, Some(1))
            .expect("a single-origin policy needs no domain")
    }

    /// Rejects a host-native `stdio` policy whose credential fence is
    /// incomplete.
    ///
    /// The start entry that resolved the machine's credential directories
    /// reports whether it found all of them. Running a host-native `stdio`
    /// server with fewer denies would be a fail-open: the missing directory
    /// would stay readable through `(allow default)`.
    fn require_complete_private_roots(
        policy: &DeploymentPolicy,
        private_roots: &crate::config::PrivateRoots,
    ) -> Result<(), ServerError> {
        if policy.security.allow_stdio_mcp && !private_roots.is_complete() {
            return Err(ServerError::Config(crate::config::ConfigError::Invalid(
                "a host-native stdio MCP policy needs every local credential directory to be \
                 resolvable; set HOME, XDG_CONFIG_HOME, NEHA_COMPUTER_HOME, and NEHA_CREDENTIAL"
                    .to_owned(),
            )));
        }
        Ok(())
    }

    /// Recovers Runs interrupted before this start.
    pub(crate) async fn recover_interrupted_runs(&self) -> Result<(), crate::store::StoreError> {
        recover_interrupted(&self.store, &self.state).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_with_ui_workers_with_clock(
        home: Home,
        ui: Option<PathBuf>,
        tool_timeout: Duration,
        public_url: Option<String>,
        worker_config: Option<crate::workers::WorkerConfig>,
        proxy: ProxyConfig,
        clock: Arc<dyn crate::expiry::Clock>,
        presence_clock: Box<dyn crate::presence::Clock>,
        auth_mode: super::AuthMode,
        private_roots: crate::config::PrivateRoots,
    ) -> Result<Self, ServerError> {
        let policy = DeploymentPolicy::resolve(
            proxy.deployment(),
            auth_mode.is_delegated(),
            public_url.as_deref().and_then(authority_of).as_deref(),
            worker_config.is_some(),
            crate::config::containerized_space(),
            None,
        )?;
        Self::open_with_ui_workers_with_clock_and_cluster(
            home,
            ui,
            tool_timeout,
            public_url,
            worker_config,
            proxy,
            clock,
            presence_clock,
            auth_mode,
            policy,
            None,
            None,
            None,
            None,
            None,
            private_roots,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_with_ui_workers_with_clock_and_cluster(
        mut home: Home,
        ui: Option<PathBuf>,
        tool_timeout: Duration,
        public_url: Option<String>,
        worker_config: Option<crate::workers::WorkerConfig>,
        proxy: ProxyConfig,
        clock: Arc<dyn crate::expiry::Clock>,
        presence_clock: Box<dyn crate::presence::Clock>,
        auth_mode: super::AuthMode,
        policy: DeploymentPolicy,
        _cluster_node: Option<ClusterNodeHandle>,
        _database_override: DatabaseSelection,
        _space_id_override: Option<Id>,
        storage_override: Option<Storage>,
        shared: Option<Arc<crate::hosting::SharedTransport>>,
        private_roots: crate::config::PrivateRoots,
    ) -> Result<Self, ServerError> {
        let deployment_mode = proxy.deployment();
        // A host-native stdio policy needs every credential directory the
        // sandbox must deny. A start entry that resolved some but not all of
        // them fails closed here instead of running with a narrower fence.
        Self::require_complete_private_roots(&policy, &private_roots)?;
        // Cluster policy tests predate the PostgreSQL requirement. Keep an
        // explicit test-only SQLite hatch; production builds ignore it.
        let sqlite_cluster_for_test = cfg!(any(test, feature = "test-support"))
            && std::env::var_os("NEHA_TEST_ALLOW_SQLITE_CLUSTER").is_some();
        #[cfg(not(feature = "postgres"))]
        if !sqlite_cluster_for_test
            && (deployment_mode.is_cluster()
                || std::env::var("NEHA_DATABASE_URL")
                    .is_ok_and(|value| value.starts_with("postgres")))
        {
            return Err(ServerError::Config(crate::config::ConfigError::Invalid(
                "this build has no PostgreSQL backend; rebuild with the postgres feature"
                    .to_owned(),
            )));
        }
        // One Space per home. Take the lock before anything under the home is
        // touched: a second server that replayed a stale projection would undo
        // changes the first one appends, and it must not clear the running
        // Space's scratch or rename its database while it is refused.
        let home_lock = Arc::new(HomeLock::acquire(&home)?);
        let worker_backed = worker_config.is_some();
        let workers_disabled = crate::workers::workers_disabled_from_env();
        let local_hosted = !worker_backed && !workers_disabled && !deployment_mode.is_cluster();
        // The container backend is switched off or absent and this deployment
        // runs no process-local Hosted Computers: startup must not invent a
        // host Workspace for an existing Hosted Computer.
        let hosted = if worker_backed {
            HostedBackend::Worker
        } else if local_hosted {
            HostedBackend::Local
        } else {
            HostedBackend::Missing
        };
        let local_plugins = policy.security.allow_stdio_mcp;
        home.prepare_after_lock(local_hosted, local_plugins)?;
        let delegated = auth_mode.is_delegated();
        let session_cookie = session_cookie_name_for(&home, &auth_mode);
        let browser_host = public_url
            .as_deref()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| browser_host(home.root()));
        let config = Config::load_with_storage(&home, storage_override)?;
        let space_config = std::sync::Arc::new(config.runtime(policy.clone()));
        let storage = config.storage.clone();
        #[cfg(feature = "postgres")]
        let database = if let Some(database) = _database_override {
            database
        } else if sqlite_cluster_for_test {
            crate::postgres::Database::Sqlite
        } else {
            crate::postgres::startup_database(deployment_mode, Some(&storage))
                .await
                .map_err(|error| ServerError::Postgres(error.to_string()))?
        };
        #[cfg(not(feature = "postgres"))]
        if deployment_mode.is_cluster()
            && !sqlite_cluster_for_test
            && !matches!(&storage, Storage::S3(_))
        {
            return Err(ServerError::Config(crate::config::ConfigError::Invalid(
                "a Cluster deployment requires an S3 File store".to_owned(),
            )));
        }
        let catalog_cache = match deployment_mode {
            DeploymentMode::Local => CatalogCache::local(home.root()),
            DeploymentMode::Standalone | DeploymentMode::Cluster => CatalogCache::Memory,
        };
        let catalog = std::sync::Arc::new(match shared.as_ref() {
            Some(shared) => CatalogStore::with_cache_and_http(
                &config.catalog,
                catalog_cache,
                shared.catalog_http(),
            ),
            None => CatalogStore::with_cache(&config.catalog, catalog_cache, policy.security),
        });
        let local_hosted = local_hosted.then(|| LocalSandboxRoot::from_home(&home));
        let local_plugins = local_plugins.then(|| {
            LocalPluginRoot::from_home(&home)
                .with_private_roots(private_roots.roots().iter().cloned())
        });
        #[cfg(feature = "postgres")]
        let (store, identity, ownership): (
            Arc<ProjectedStore>,
            Identity,
            Arc<dyn crate::ownership::OwnershipGuard>,
        ) = match database {
            crate::postgres::Database::Postgres(pools) => {
                let space_id = if let Some(space_id) = _space_id_override {
                    space_id
                } else {
                    crate::postgres::space_id_for_home(&home, auth_mode.space_id())
                        .map_err(|error| ServerError::Postgres(error.to_string()))?
                };
                let record = Arc::new(
                    Store::open_postgres_with_node(
                        (*pools.business).clone(),
                        (*pools.control).clone(),
                        space_id,
                        _cluster_node,
                    )
                    .await?,
                );
                #[cfg(feature = "test-support")]
                if FAIL_NEXT_OPEN
                    .lock()
                    .expect("activation failure injection")
                    .remove(&space_id)
                {
                    return Err(ServerError::Postgres(
                        "injected activation failure".to_owned(),
                    ));
                }
                let store = ProjectedStore::open(record).await?;
                let ownership = store
                    .ownership_guard()
                    .expect("a PostgreSQL Store holds its lease");
                let identity = Identity::open_postgres_fenced(
                    (*pools.business).clone(),
                    space_id,
                    store
                        .space_lease()
                        .expect("a PostgreSQL Store holds its lease"),
                )
                .await?;
                (store, identity, ownership)
            }
            crate::postgres::Database::Sqlite => {
                let store = ProjectedStore::open(Arc::new(
                    Store::open_with_space(&home, auth_mode.space_id()).await?,
                ))
                .await?;
                let identity = Identity::open(&home).await?;
                (
                    store,
                    identity,
                    home_lock.clone() as Arc<dyn crate::ownership::OwnershipGuard>,
                )
            }
        };
        #[cfg(not(feature = "postgres"))]
        let (store, identity, ownership): (
            Arc<ProjectedStore>,
            Identity,
            Arc<dyn crate::ownership::OwnershipGuard>,
        ) = {
            let store = ProjectedStore::open(Arc::new(
                Store::open_with_space(&home, auth_mode.space_id()).await?,
            ))
            .await?;
            let identity = Identity::open(&home).await?;
            (
                store,
                identity,
                home_lock.clone() as Arc<dyn crate::ownership::OwnershipGuard>,
            )
        };
        let runtime = SharedRuntime::default();
        store.add_commit_observer({
            let runtime = Arc::clone(&runtime);
            Arc::new(move |events| {
                if let Ok(mut runtime) = runtime.lock() {
                    runtime.observe_events(events);
                }
            })
        });
        let closed = Arc::new(AtomicBool::new(false));
        let (stopping, _) = broadcast::channel(1);
        let runs = Arc::new(RunQueue::new());
        store.set_fatal_handler(Arc::new({
            let closed = Arc::clone(&closed);
            let stopping = stopping.clone();
            let runs = Arc::clone(&runs);
            move || {
                closed.store(true, Ordering::SeqCst);
                runs.stop();
                let _ = stopping.send(());
            }
        }));
        let blobs = Blobs::open(&home, &storage)?;
        match blobs.check().await {
            Ok(()) => {}
            // A store that is temporarily unreachable does not refuse the
            // start: File operations answer 503 until it returns.
            Err(error) if error.is_unavailable() => {
                tracing::warn!(
                    target: "neha::space",
                    event = "space.storage.unavailable",
                    storage_kind = crate::diagnostics::storage_kind(&storage),
                    error_kind = error.kind(),
                    "the File store is temporarily unavailable; File operations will answer 503"
                );
            }
            Err(source) => {
                return Err(ServerError::FileStore {
                    storage: Box::new(storage.clone()),
                    kind: source.kind(),
                });
            }
        }
        let invite = replay_record(
            &home,
            &store,
            &runtime,
            &identity,
            delegated,
            hosted,
            auth_mode.space_id(),
        )
        .await?;
        let (secrets, push, model) = open_services(
            &home,
            &store,
            public_url.as_deref(),
            shared.as_deref(),
            policy.security,
        )
        .await?;
        let (events, _) = broadcast::channel(256);
        let (revocations, _) = broadcast::channel(64);
        let fanout = Arc::new(crate::server::FanoutRouter::default());
        store.set_publisher(events.clone(), Arc::clone(&fanout));
        let worker_runtime = match worker_config {
            Some(config) => {
                let runtime = match shared.as_ref() {
                    Some(shared) => {
                        crate::workers::WorkerRuntime::with_http(config, shared.worker_http())
                    }
                    None => crate::workers::WorkerRuntime::new(config),
                }
                .map_err(ServerError::Worker)?;
                runtime.set_epoch(ownership.fencing_token());
                Some(runtime)
            }
            None => None,
        };

        let auth_state = crate::auth_state::local();
        let authenticators = crate::authenticator::Challenges::with_backend(
            Arc::clone(&auth_state),
            auth_mode.space_id().unwrap_or("space"),
        );
        let state = store.shared_state();
        crate::commands::migrate_installed_packages(&home, &state, &blobs).await;
        let server = Self {
            _home_lock: home_lock,
            ownership,
            plane: Arc::new(crate::commands::plane::CommandPlane {
                config: space_config.clone(),
                local_hosted,
                local_plugins,
                store: Arc::clone(&store),
                closed: Arc::clone(&closed),
                identity,
                blobs: Arc::new(blobs),
                authenticators,
                state: Arc::clone(&state),
                runtime: Arc::clone(&runtime),
                secrets: Arc::new(secrets),
                catalog,
                events,
                fanout: Arc::clone(&fanout),
                revocations,
                links: Arc::new(if worker_runtime.is_some() {
                    ComputerLinks::with_hosted_workers()
                } else {
                    ComputerLinks::new()
                }),
                screens: Arc::new(crate::screens::Screens::with_state(state)),
                presence: crate::presence::Presence::with_clock(presence_clock),
                pairings: tokio::sync::Mutex::new(PairingAttempts::default()),
                approvals: Arc::new(tokio::sync::Mutex::new(())),
                groups: Arc::new(crate::commands::GroupLocks::default()),
                board_attachments: Arc::new(tokio::sync::Mutex::new(())),
                computer_assignments: tokio::sync::Mutex::new(()),
                management: tokio::sync::Mutex::new(()),
                worker_runtime,
                provider_writes: tokio::sync::Mutex::new(()),
                provider_commit: Arc::new(tokio::sync::Mutex::new(())),
                library: tokio::sync::Mutex::new(()),
                mcp_tools: crate::commands::McpToolsCache::default(),
                roles: tokio::sync::Mutex::new(()),
                runs,
                expiry: crate::expiry::Expiry::with_clock(
                    clock,
                    space_config.limits.unattended_expiry,
                ),
                standing: std::sync::Arc::new(crate::standing::StandingControl::with_fanout(
                    space_config.limits,
                    Arc::clone(&fanout),
                )),
                package_indexes: crate::package_index::PackageIndexCache::default(),
                signins: tokio::sync::Mutex::new(HashMap::new()),
                signin_start: tokio::sync::Mutex::new(()),
                oauth: match shared.as_ref() {
                    Some(shared) => {
                        crate::oauth::OAuthClient::with_http(shared.oauth_http(), policy.security)
                    }
                    None => crate::oauth::OAuthClient::with_policy(policy.security),
                },
                auth_mode,
                browser_host,
                public_url,
            }),
            storage,
            invite: Mutex::new(invite),
            login: Mutex::new(LoginLimiter::default()),
            joins: Mutex::new(LoginLimiter::default()),
            passkeys: None,
            auth_state,
            model,
            stopping,
            tool_timeout,
            pairs: Mutex::new(PairLimiter::default()),
            device_polls: Mutex::new(PairLimiter::default()),
            pair_work: tokio::sync::Semaphore::new(ANONYMOUS_PAIR_PERMITS),
            start_ticket: Mutex::new(None),
            closed,
            ws_clients: AtomicU64::new(0),
            #[cfg(feature = "postgres")]
            idle_since: Mutex::new(None),
            live_sockets: AtomicU64::new(0),
            workers_running: AtomicU64::new(0),
            uploads: Mutex::new(std::collections::HashMap::new()),
            ui,
            session_cookie,
            browser_authority: Mutex::new(None),
            proxy,
            push,
            provisioning: tokio::sync::Mutex::new(()),
        };
        if delegated {
            server
                .links
                .set_public_host(Some(server.browser_host.clone()));
        } else if let Ok(host) = std::env::var("NEHA_BOT_HOST")
            && !host.trim().is_empty()
        {
            server.links.set_public_host(Some(host.trim().to_owned()));
        }
        Ok(server)
    }

    /// Returns the lock that serializes uploads in one Chat.
    ///
    /// Two uploads of the same bytes must not both record a File; a Bot's run
    /// holds its own lock and never waits on this one.
    pub(super) fn upload_lock(&self, chat: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.uploads.lock().expect("upload lock");
        Arc::clone(
            locks
                .entry(chat)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Returns whether the Space has stopped accepting work.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Subscribes to the synchronous fatal/normal-close signal.
    pub(crate) fn subscribe_stopping(&self) -> broadcast::Receiver<()> {
        self.stopping.subscribe()
    }

    /// Returns the shared Pod membership for PostgreSQL Spaces.
    #[cfg(feature = "postgres")]
    pub(crate) fn cluster_node(&self) -> Option<Arc<crate::postgres::cluster::ClusterNode>> {
        self.store.cluster_node()
    }

    /// Marks the Pod draining before shutdown releases any Space.
    pub(crate) async fn begin_drain(&self) {
        #[cfg(feature = "postgres")]
        if let Some(node) = self.cluster_node()
            && let Err(error) = node.drain().await
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_failed",
                error = %error,
                "the Pod could not persist its draining marker"
            );
        }
    }

    /// Returns whether all four passivity conditions held for the idle window.
    #[cfg(feature = "postgres")]
    pub(crate) fn passivation_due(&self, idle_window: Duration) -> bool {
        let busy_runs = self.state.read().is_ok_and(|state| {
            state.runs.values().any(|run| {
                matches!(
                    run.status,
                    crate::state::RunStatus::Queued
                        | crate::state::RunStatus::Running
                        | crate::state::RunStatus::Waiting
                )
            })
        });
        let busy = self.ws_clients.load(Ordering::SeqCst) > 0
            || busy_runs
            || self.workers_running.load(Ordering::SeqCst) > 0
            || self.links.connected() > 0;
        let mut since = self.idle_since.lock().expect("passivation clock");
        if busy {
            *since = None;
            return false;
        }
        let started = *since.get_or_insert_with(Instant::now);
        started.elapsed() >= idle_window
    }

    /// Closes this runtime immediately after local or database self-fencing.
    pub(crate) async fn fence_local(&self) -> bool {
        let lost = self.ownership.assert_live().is_err() || {
            #[cfg(feature = "postgres")]
            {
                self.cluster_node().is_some_and(|node| node.is_fenced())
            }
            #[cfg(not(feature = "postgres"))]
            {
                false
            }
        };
        if !lost {
            return false;
        }
        self.close();
        self.runs.shutdown().await;
        true
    }

    /// Starts due background work after a cold Space is activated.
    pub(crate) fn wake(&self) {
        self.runs.wake_all_deps(&self.run_deps());
    }

    /// Returns the narrow capabilities a Run pump owns.
    pub(crate) fn run_deps(&self) -> RunDeps {
        RunDeps {
            _home_lock: Arc::clone(&self._home_lock),
            store: Arc::clone(&self.store),
            state: Arc::clone(&self.state),
            runtime: Arc::clone(&self.runtime),
            config: self.config.clone(),
            local_hosted: self.local_hosted.clone(),
            local_plugins: self.local_plugins.clone(),
            blobs: Arc::clone(&self.blobs),
            secrets: Arc::clone(&self.secrets),
            model: Arc::clone(&self.model),
            events: self.events.clone(),
            tool_timeout: self.tool_timeout,
            links: Arc::clone(&self.links),
            screens: Arc::clone(&self.screens),
            approvals: Arc::clone(&self.approvals),
            groups: Arc::clone(&self.groups),
            provider_commit: Arc::clone(&self.provider_commit),
            runs: Arc::clone(&self.runs),
            expiry: self.expiry.clone(),
            standing: Arc::clone(&self.standing),
            plane: Arc::clone(&self.plane),
            closed: Arc::clone(&self.closed),
        }
    }

    /// Waits for every accepted upgrade handler to end, bounded.
    ///
    /// Each handler owns a server handle and the home lock lives as long as the
    /// last one, so a stop must wait for the handlers themselves: a fixed
    /// reference-count deadline could return while a starved handler still owned
    /// the lock. The count starts at the upgrade response, before axum spawns
    /// the task, so a handler the runtime has not polled yet is still counted.
    /// A handler stuck past the bound is reported and the stop continues: it
    /// must never hang, and the OS releases the lock at process exit anyway.
    pub(crate) async fn wait_for_accepted_sockets(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.live_sockets.load(Ordering::SeqCst) > 0 && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let sockets_left = self.live_sockets.load(Ordering::SeqCst);
        if sockets_left > 0 {
            tracing::warn!(
                target: "neha::space",
                event = "space.shutdown.sockets",
                remaining = sockets_left,
                "accepted sockets are still running after the stop deadline"
            );
        }
    }

    /// Refuses new work, then lets the queue drain.
    ///
    /// Accepted sockets are told to end: their handlers hold a server handle,
    /// and the home lock lives as long as the last one.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.runs.stop();
        let _ = self.stopping.send(());
    }

    /// Returns the router a listener serves.
    pub fn router(self: &Arc<Self>) -> Router {
        let mut router = Router::new()
            .route("/healthz", get(health))
            .route("/readyz", get(ready))
            .route("/internal/spaces/{id}/wake", post(wake_space))
            .route("/metrics", any(metrics))
            .route("/api/me", get(me))
            .route("/api/diagnostics", get(diagnostics))
            .route("/api/logout", post(logout))
            .route("/api/push", get(push_status))
            .route(
                "/api/push/subscriptions",
                post(push_subscribe).delete(push_unsubscribe),
            )
            .route("/api/shell", get(shell_recovery))
            .route("/api/socket", get(socket))
            .route("/api/computer/socket", get(computer_socket))
            .route("/api/computer/screen", get(computer_screen))
            .route("/api/screens/{bot}", get(screen))
            .route("/api/computer/ticket", post(computer_ticket))
            .route("/api/computer/pair", post(computer_pair))
            .route("/api/computers/pair", post(computer_pair_start))
            .route("/api/computers/pair/{device}", post(computer_pair_poll))
            .route(
                "/api/chats/{chat}/files",
                post(file_upload).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize)),
            )
            .route("/api/files/{id}", get(file_download))
            .route(
                "/api/runs/{run}/actions/{action}/image",
                get(run_action_image),
            )
            .route("/api/bot/messages", post(bot_message))
            .route(
                "/api/bot/files",
                post(bot_file_upload).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize)),
            )
            .route("/api/bot/files/{id}", get(bot_file_download))
            .route(
                "/api/bot/pages",
                post(bot_page_create).layer(DefaultBodyLimit::max(MAX_PAGE_BYTES as usize)),
            )
            .route(
                "/api/bot/pages/{page}",
                post(bot_page_save).layer(DefaultBodyLimit::max(MAX_PAGE_BYTES as usize)),
            )
            .route("/api/pages/{page}/content", get(page_content))
            .route("/api/mcp/signin/bind", get(mcp_sign_in_bind))
            .route("/api/mcp/signin/{key}/callback", get(mcp_sign_in_callback))
            .route("/api/mcp/card/sandbox", get(mcp_card_sandbox))
            .route("/api", any(api_not_found))
            .route("/api/", any(api_not_found))
            .route("/api/{*rest}", any(api_not_found));
        if self.delegated() {
            use super::directory;
            router = router
                .route("/api/space/members", get(directory::members))
                .route(
                    "/api/space/members/{local_user_id}/remove-impact",
                    get(directory::remove_impact).post(directory::remove_impact),
                )
                .route(
                    "/api/space/members/{local_user_id}/remove",
                    post(directory::remove_member),
                )
                .route(
                    "/api/space/members/{local_user_id}/reset-authenticator",
                    post(directory::reset_authenticator),
                )
                .route(
                    "/api/space/leave-impact",
                    get(directory::leave_impact).post(directory::leave_impact),
                )
                .route("/api/space/leave", post(directory::leave_space))
                .route(
                    "/api/space/invitations",
                    get(directory::invitations).post(directory::create_invitation),
                )
                .route(
                    "/api/space/invitations/{invitation_id}/revoke",
                    post(directory::revoke_invitation),
                );
        }
        if self.delegated() && !self.single_origin() {
            router = router.route("/__auth", get(super::delegated::host_auth));
        } else if !self.delegated() {
            router = router
                .route("/api/join", post(join))
                .route("/api/login", post(login))
                .route("/api/passkey", get(passkey_list))
                .route(
                    "/api/passkey/{id}",
                    delete(passkey_remove).patch(passkey_rename),
                )
                .route("/api/passkey/register/start", post(passkey_register_start))
                .route(
                    "/api/passkey/register/finish",
                    post(passkey_register_finish),
                )
                .route("/api/passkey/login/start", post(passkey_login_start))
                .route("/api/passkey/login/finish", post(passkey_login_finish))
                .route("/api/devices/login", post(device_login_start))
                .route("/api/devices/login/{device}", post(device_login_poll));
        }
        if !self.single_origin() {
            router = router.route("/api/logout/space", post(logout_space));
        }
        let router = if self.auth_mode.is_delegated() && !self.single_origin() {
            router.fallback(get(super::delegated::space_page))
        } else if self.single_origin() || self.ui.is_some() {
            router.fallback(get(client_file))
        } else {
            router.route("/invite", get(invite_page))
        };
        router
            .route_layer(middleware::from_fn(matched_route))
            .layer(DefaultBodyLimit::max(64 * 1024))
            .layer(middleware::from_fn_with_state(
                Arc::clone(self),
                internal_gateway_guard,
            ))
            .layer(middleware::from_fn_with_state(Arc::clone(self), guard))
            .layer(middleware::from_fn(trace_request))
            .with_state(Arc::clone(self))
    }

    /// Returns the invitation secret while the Space has no account.
    pub fn invite_secret(&self) -> Option<String> {
        self.invite
            .lock()
            .expect("invite lock")
            .as_ref()
            .map(|invite| invite.secret.clone())
    }

    pub(super) fn consume_invite(&self) {
        *self.invite.lock().expect("invite lock") = None;
    }
}

/// Refuses internal control requests that did not come from an authenticated
/// Gateway in the configured CIDR. Local and Standalone starts keep their
/// existing routing because they do not enable Gateway authentication.
async fn internal_gateway_guard(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if request.uri().path().starts_with("/internal/") {
        let allowed = server.proxy.internal_allowed(
            peer.ip(),
            request.method(),
            request.uri(),
            request.headers(),
        ) || (!server.proxy.internal_auth_required() && peer.ip().is_loopback());
        if !allowed {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    next.run(request).await
}

/// Activates due background work without admitting a cold Space to ordinary traffic.
async fn wake_space(
    State(server): State<Arc<SpaceServer>>,
    AxumPath(id): AxumPath<Id>,
) -> Response {
    if server
        .auth_mode
        .space_id()
        .is_some_and(|space_id| space_id != id.to_string())
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    server.wake();
    StatusCode::NO_CONTENT.into_response()
}

/// Notes old Vault files without importing or deleting them.
///
/// SQLite is authoritative after the upgrade. Old files may be the only copy of
/// a pre-upgrade value, so the start leaves them in place and tells the operator
/// that affected entries need to be filled again.
fn warn_legacy_vault_files(home: &Home) {
    let directory = home.root().join("secrets");
    let listing = match std::fs::read_dir(&directory) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.legacy_files.unreadable",
                error = %error,
                "cannot check for old Vault files; the start continues"
            );
            return;
        }
    };
    let mut found = 0usize;
    for file in listing.flatten() {
        if file
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("vault-") && name.ends_with(".key"))
        {
            found += 1;
        }
    }
    if found > 0 {
        tracing::warn!(
            target: "neha::vault",
            event = "vault.legacy_files",
            files = found,
            "old Vault files are ignored; affected entries need to be filled again"
        );
    }
}

/// Binds a home on loopback and starts serving it.
pub async fn start(home: Home, port: u16) -> Result<Running, ServerError> {
    start_with(
        home,
        port,
        None,
        neha_computer::local::DEFAULT_TIMEOUT,
        public_url_from_env()?,
    )
    .await
}

/// Binds a home on loopback and starts serving it with a browser client.
pub async fn start_with_ui(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
) -> Result<Running, ServerError> {
    start_with_ui_public(home, port, ui, public_url_from_env()?).await
}

/// Starts a UI-serving Space with an explicit public origin.
///
/// The origin is a full `https://` origin. `--domain` builds one from a host;
/// tests pass an origin directly.
pub async fn start_with_ui_public(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    public_url: Option<String>,
) -> Result<Running, ServerError> {
    start_with(
        home,
        port,
        ui,
        neha_computer::local::DEFAULT_TIMEOUT,
        normalize_public_url(public_url)?,
    )
    .await
}

/// Binds a home on loopback and starts serving it with a tool time limit.
pub async fn start_with_tool_timeout(
    home: Home,
    port: u16,
    tool_timeout: Duration,
) -> Result<Running, ServerError> {
    start_with(home, port, None, tool_timeout, public_url_from_env()?).await
}

async fn start_with(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    public_url: Option<String>,
) -> Result<Running, ServerError> {
    start_with_workers(
        home,
        port,
        ui,
        tool_timeout,
        public_url,
        crate::workers::WorkerConfig::from_env(),
    )
    .await
}

/// Starts a Space with an explicit worker configuration, for tests.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_worker_config(
    home: Home,
    port: u16,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Running, ServerError> {
    start_with_workers(
        home,
        port,
        None,
        neha_computer::local::DEFAULT_TIMEOUT,
        public_url_from_env()?,
        worker_config,
    )
    .await
}

/// Starts a test Space with an explicit clock for unattended expiry.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_clock(
    home: Home,
    port: u16,
    clock: Arc<dyn crate::expiry::Clock>,
) -> Result<Running, ServerError> {
    let startup = prepare_start_with(port, None, None).await?;
    start_prepared_with_clock(
        home,
        None,
        neha_computer::local::DEFAULT_TIMEOUT,
        startup,
        clock,
        Box::new(crate::presence::SystemClock),
    )
    .await
}

/// Validates the startup configuration and binds its listener.
///
/// Resolve the configuration in one place before the caller opens its home.
/// A hostname is resolved once here and every address is checked; the bound
/// address is checked again so a wildcard listener cannot pass by name. This
/// is the production entry, so it also reads the deployment's worker
/// configuration.
pub async fn prepare_start(port: u16, public_url: Option<String>) -> Result<Startup, ServerError> {
    prepare_start_with(port, public_url, crate::workers::WorkerConfig::from_env()).await
}

pub(super) async fn prepare_start_with(
    port: u16,
    public_url: Option<String>,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Startup, ServerError> {
    let public_url = normalize_public_url(public_url)?;
    let deployment = DeploymentMode::from_env()?;
    let proxy = ProxyConfig::from_env(deployment).map_err(ServerError::TrustedProxies)?;
    // A containerized Space listens on its private network so Caddy and its
    // workers can reach it; a Local Space keeps the loopback default. A
    // listener beyond this machine needs the TLS proxy its public origin names.
    let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let addresses = (bind.as_str(), port)
        .to_socket_addrs()
        .map_err(ServerError::Io)?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(ServerError::Io(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("{bind}:{port} resolves to no address"),
        )));
    }
    for address in &addresses {
        refuse_unencrypted_listener(*address, public_url.as_deref())?;
    }
    let mut last_error = None;
    let mut listener = None;
    for address in addresses {
        match TcpListener::bind(address).await {
            Ok(bound) => {
                listener = Some(bound);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    let listener = listener.ok_or_else(|| {
        ServerError::Io(last_error.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no address to bind")
        }))
    })?;
    let addr = listener.local_addr()?;
    refuse_unencrypted_listener(addr, public_url.as_deref())?;

    Ok(Startup {
        listener,
        addr,
        public_url,
        proxy,
        worker_config,
        private_roots: crate::config::PrivateRoots::default(),
    })
}

/// Starts a UI-serving Space from a prepared start.
pub async fn start_with_ui_prepared(
    home: Home,
    ui: Option<PathBuf>,
    startup: Startup,
) -> Result<Running, ServerError> {
    start_prepared(home, ui, neha_computer::local::DEFAULT_TIMEOUT, startup).await
}

async fn start_with_workers(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    public_url: Option<String>,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Running, ServerError> {
    let startup = prepare_start_with(port, public_url, worker_config).await?;
    start_prepared(home, ui, tool_timeout, startup).await
}

async fn start_prepared(
    home: Home,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    startup: Startup,
) -> Result<Running, ServerError> {
    start_prepared_with_clock(
        home,
        ui,
        tool_timeout,
        startup,
        Arc::new(crate::expiry::SystemClock),
        Box::new(crate::presence::SystemClock),
    )
    .await
}

pub(super) async fn start_prepared_with_clock(
    home: Home,
    ui: Option<PathBuf>,
    tool_timeout: Duration,
    startup: Startup,
    clock: Arc<dyn crate::expiry::Clock>,
    presence_clock: Box<dyn crate::presence::Clock>,
) -> Result<Running, ServerError> {
    crate::diagnostics::install_propagator();
    let _ = crate::metrics::install();
    if let Some(reason) = crate::metrics::token_problem() {
        tracing::warn!(
            target: "neha::metrics",
            event = "metrics.disabled",
            reason,
            "NEHA_METRICS_TOKEN is invalid, so the metrics endpoint stays closed"
        );
    }
    let ui_enabled = ui.is_some();
    if let Some(dir) = &ui
        && !dir.join("index.html").is_file()
    {
        return Err(ServerError::Ui(dir.clone()));
    }
    let Startup {
        listener,
        addr,
        public_url,
        proxy,
        worker_config,
        private_roots,
    } = startup;
    let home_root = home.root().to_path_buf();
    let ticket_path = ticket::path(&home);
    let ticket_configuration = ticket::configuration_directory(&home);
    let mut server = SpaceServer::open_with_ui_workers_with_clock(
        home,
        ui,
        tool_timeout,
        public_url,
        worker_config,
        proxy,
        clock,
        presence_clock,
        super::AuthMode::Local,
        private_roots,
    )
    .await?;
    // A ceremony names the origin the browser loaded, which includes the
    // port a Space on port zero learns only after its listener is bound.
    let browser_origin = match &server.public_url {
        Some(public) => public.clone(),
        None => format!("http://{}:{}", server.browser_host, addr.port()),
    };
    server.passkeys = browser_origin
        .parse::<crate::passkey::Origin>()
        .ok()
        .and_then(|origin| {
            crate::passkey::Passkeys::with_backend(&origin, server.auth_state.clone(), "space").ok()
        });
    let server = Arc::new(server);
    validate_client_directory(&server, &home_root, ticket_configuration.as_deref()).await?;
    let browser_authority = match &server.public_url {
        Some(public) => public.strip_prefix("https://").unwrap_or(public).to_owned(),
        None => format!("{}:{}", server.browser_host, addr.port()),
    };
    *server
        .browser_authority
        .lock()
        .expect("browser authority lock") = Some(browser_authority);
    if let Ok(mut runtime) = server.runtime.lock() {
        runtime.url = Some(format!("http://{addr}"));
    }
    // Capture the cursor before recovery. A run that recovery fails during
    // startup is a RunFinished and belongs to this start's notification stream.
    let push_cursor = server.store.last_seq().await.map_err(ServerError::Store)?;
    recover_interrupted(&server.store, &server.state).await?;
    server.catalog.clone().spawn_background();
    reconcile_pairings(&server).await?;
    // The record is the truth about Computers: a token whose Computer the
    // replay does not hold is an orphan from a crash between a pairing's token
    // write and its append, and must not authenticate anything.
    let recorded: Vec<Id> = server
        .state
        .read()
        .map_err(|_| {
            ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
        })?
        .computers
        .keys()
        .copied()
        .collect();
    server
        .identity
        .forget_unrecorded_computer_tokens(&recorded)
        .await?;
    // A local ticket binds one start of the Space: the previous start's
    // tickets are void before this one issues its own for the Admin.
    ticket::clear(&server.identity).await?;
    // The standard configuration directory is the only place the file lives.
    // A Space clears and writes only its own `spaces/<home-key>` folder, so
    // starting one Space never removes another Space's waiting ticket. When
    // neither XDG_CONFIG_HOME nor HOME names a directory no file ticket is
    // issued; a pairing takes its ticket from the signed-in CLI instead.
    if let Some(path) = &ticket_path {
        ticket::remove_file(path).await?;
    }
    let start_ticket = match (server.identity.owner_account().await?, ticket_path) {
        (Some(admin), Some(path)) => {
            let url = format!("http://{addr}");
            let start = ticket::issue_for_start(&server.identity, &path, admin.id, &url).await?;
            *server.start_ticket.lock().expect("start ticket lock") = Some(start.clone());
            Some(start)
        }
        (Some(_), None) | (None, _) => None,
    };
    let router = server.router();
    let storage = server.storage.clone();
    let running = Running::spawn(
        server,
        listener,
        addr,
        router,
        push_cursor,
        start_ticket.map(|start| start.path),
        storage,
        home_root,
    )
    .await?;

    tracing::info!(
        target: "neha::space",
        event = "space.start",
        version = env!("CARGO_PKG_VERSION"),
        schema_version = crate::schema::build_schema_version(),
        protocol_version = neha::surface::PROTOCOL_VERSION,
        addr = %addr,
        public_origin = running.server.public_url.as_deref().unwrap_or(""),
        storage_kind = storage_kind(running.storage()),
        worker_mode = running.server.worker_runtime.is_some(),
        ui = ui_enabled,
        "the Space is serving"
    );

    Ok(running)
}

async fn validate_client_directory(
    server: &SpaceServer,
    home_root: &Path,
    ticket_configuration: Option<&Path>,
) -> Result<(), ServerError> {
    let Some(dir) = &server.ui else {
        return Ok(());
    };
    let root = tokio::fs::canonicalize(dir)
        .await
        .map_err(|_| ServerError::Ui(dir.clone()))?;
    let index = tokio::fs::canonicalize(root.join("index.html"))
        .await
        .map_err(|_| ServerError::Ui(dir.clone()))?;
    if !index.starts_with(&root) || !index.is_file() {
        return Err(ServerError::Ui(dir.clone()));
    }
    let home = tokio::fs::canonicalize(home_root)
        .await
        .map_err(|_| ServerError::Ui(dir.clone()))?;
    if root.starts_with(&home) || home.starts_with(&root) {
        return Err(ServerError::UiOverlapsHome(dir.clone()));
    }
    // The standard configuration directory holds the plaintext local ticket
    // (and the saved Computer credential). A static root that can reach it
    // would serve the secret as a File, and the file's 0600 mode would not
    // stop the Space itself from reading it. The check is by path, so it also
    // covers a ticket folder the current start has not created yet.
    if let Some(config) = ticket_configuration {
        let config = resolve_path(config)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        if root.starts_with(&config) || config.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
    }
    // A credential file named in the environment is hidden from Bots like the
    // saved pairing; a static root that can reach it (or its folder) would
    // hand the secret to a caller that has not signed in.
    if let Some(credential) = std::env::var_os("NEHA_CREDENTIAL").map(PathBuf::from) {
        let credential = resolve_path(&credential)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        let parent = credential
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| credential.clone());
        if root.starts_with(&parent)
            || parent.starts_with(&root)
            || credential.starts_with(&root)
            || root == credential
        {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
    }
    // The daemon's machine configuration directory holds `computer.json`,
    // which carries a Computer's credential; a static root that reaches it
    // would serve that bearer to a caller that has not signed in.
    if let Some(computer_home) = std::env::var_os("NEHA_COMPUTER_HOME").map(PathBuf::from) {
        let directory = resolve_path(&computer_home)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        if root.starts_with(&directory) || directory.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
    }

    Ok(())
}

/// Resolves `path` to an absolute path even when it does not exist yet.
///
/// The deepest existing ancestor is canonicalized and the missing names are
/// appended, so the result follows symlinks of the part that exists while the
/// rest is compared by name.
async fn resolve_path(path: &Path) -> Result<PathBuf, std::io::Error> {
    let mut path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match tokio::fs::canonicalize(&path).await {
            Ok(mut resolved) => {
                for name in missing.iter().rev() {
                    resolved.push(name);
                }

                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = path.file_name().map(|name| name.to_os_string()) else {
                    return Err(error);
                };
                path.pop();
                missing.push(name);
                if path.as_os_str().is_empty() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn ready(State(server): State<Arc<SpaceServer>>) -> Response {
    if server.is_closed() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "shutting_down"})),
        )
            .into_response()
    } else {
        (StatusCode::OK, Json(serde_json::json!({"status": "ready"}))).into_response()
    }
}

async fn metrics(
    State(server): State<Arc<SpaceServer>>,
    method: axum::http::Method,
    headers: HeaderMap,
) -> Response {
    let Some(expected) = crate::metrics::token() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if method != axum::http::Method::GET {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(axum::http::header::ALLOW, "GET")],
        )
            .into_response();
    }
    let supplied = crate::credentials::request_credential(&headers)
        .ok()
        .flatten()
        .unwrap_or("");
    let authorized = supplied.len() == expected.len()
        && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()));
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let instruments = crate::metrics::install();
    instruments.scrape();
    let (queued, running, waiting) = match server.store.reader().run_status_counts().await {
        Ok(counts) => (counts.queued, counts.running, counts.waiting),
        Err(_) => {
            instruments.store_error("metrics");
            (0, 0, 0)
        }
    };
    instruments.runs_queued.record(queued, &[]);
    instruments.runs_running.record(running, &[]);
    instruments.runs_waiting.record(waiting, &[]);
    instruments
        .ws_clients
        .record(server.ws_clients.load(Ordering::Relaxed), &[]);
    instruments
        .computers_connected
        .record(server.links.connected() as u64, &[]);
    instruments
        .workers_running
        .record(server.workers_running.load(Ordering::Relaxed), &[]);
    let seq = server
        .store
        .last_seq()
        .await
        .map_or(0, |seq| u64::try_from(seq.as_i64()).unwrap_or(0));
    instruments.record_seq.record(seq, &[]);
    let bytes = match server.store.record_bytes().await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => server
            .store
            .database_file()
            .and_then(|path| std::fs::metadata(path).ok())
            .map_or(0, |metadata| metadata.len()),
        Err(_) => 0,
    };
    instruments.record_bytes.record(bytes, &[]);

    match instruments.render() {
        Ok(body) => (
            [
                (CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8"),
                (CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn health() -> &'static str {
    "ok"
}

async fn api_not_found() -> Response {
    ApiError::not_found("no such API route").into_response()
}

/// Reports the log filter without echoing a custom directive's private text.
fn log_report_value() -> &'static str {
    match std::env::var("NEHA_LOG").as_deref() {
        Ok("off") => "off",
        Ok("error") => "error",
        Ok("warn") => "warn",
        Ok("info") => "info",
        Ok("debug") => "debug",
        Ok("trace") => "trace",
        Ok(_) => "custom",
        Err(_) => "default",
    }
}

/// Answers the Admin with a local, content-free report for support.
///
/// The report carries identifiers and counts so it can be correlated with the
/// logs, but never message text, display names, paths, prompts, tool arguments,
/// credentials, or raw error strings.
async fn diagnostics(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<Value>, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden("only the Admin may read diagnostics"));
    }
    let (accounts, bots, chats, computers) = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let computers = json!({
            // A simulated Computer is online whenever the Space is; a remote
            // one only while its channel is up, exactly as the Computer views
            // show it.
            "online": state.computers.values().filter(|computer| {
                let remote = computer.kind == "local"
                    || (computer.kind == "hosted" && server.links.hosted_workers());
                !remote || server.links.online(computer.id)
            }).count(),
            "offline": state.computers.values().filter(|computer| {
                let remote = computer.kind == "local"
                    || (computer.kind == "hosted" && server.links.hosted_workers());
                remote && !server.links.online(computer.id)
            }).count(),
        });
        (
            state.users.len(),
            state.bots.len(),
            state.chats.len(),
            computers,
        )
    };
    let projection = server
        .store
        .reader()
        .projection_metrics()
        .await
        .map_err(|_| ApiError::internal("projection metrics"))?;
    let recent_runs: Vec<Value> = projection
        .recent_runs
        .into_iter()
        .map(|run| {
            json!({
                "run": run.id,
                "bot": run.bot,
                "status": run.status,
                "queued_seq": run.queued_seq,
                "started_seq": run.started_seq,
                "usage": run.usage,
            })
        })
        .collect();
    let counts = json!({
        "accounts": accounts,
        "bots": bots,
        "chats": chats,
        "computers": computers,
        "runs": {
            "queued": projection.queued,
            "running": projection.running,
            "waiting": projection.waiting,
        },
        "approvals_pending": projection.approvals_pending,
    });
    let storage = match &server.storage {
        Storage::Local => "local",
        Storage::S3(_) => "s3",
    };
    Ok(Json(json!({
        "report": "neha-diagnostics/1",
        "notice": "This report comes from this machine and contains no message content; review it before sharing.",
        "build": {
            "version": env!("CARGO_PKG_VERSION"),
            "schema_version": crate::schema::build_schema_version(),
            "protocol_version": neha::surface::PROTOCOL_VERSION,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        },
        "runtime": {
            "uptime_seconds": crate::metrics::uptime_seconds(),
            "address": if server.public_url.is_some() { "public" } else { "loopback" },
            "storage": storage,
            "workers": server.worker_runtime.is_some(),
            "catalog_refresh_hours": server.catalog.refresh_hours(),
        },
        "counts": counts,
        "recent_runs": recent_runs,
        "configuration": {
            // A report is shareable: a custom filter can name private targets,
            // so only a plain level is echoed and everything else is `custom`.
            "log": log_report_value(),
            "log_format": match std::env::var("NEHA_LOG_FORMAT").as_deref() {
                Ok("json") => "json",
                Ok("text") => "text",
                Ok(_) => "custom",
                Err(_) => "json",
            },
            "metrics_enabled": crate::metrics::token().is_some(),
        },
    })))
}

/// Heals a join a crash left between the account, the record, and the
/// invitation it claimed.
///
/// A join claims the invitation, writes the account, appends
/// `neha.user.joined`, and finishes the claim. A crash between any two steps
/// leaves one of these states, and this settles each before the Space accepts
/// connections:
///
/// - the claim names a User the record holds: finish the claim, so the link
///   admits no one else;
/// - the claim names no recorded User: release it, so the link admits one
///   Person again; the account, when it exists, is dropped below;
/// - an account the record never saw: drop it and its tokens.
///
/// The record decides every role, so the stored roles are brought in step
/// here too. A record whose User has no account cannot sign in and is refused
/// rather than served broken.
async fn reconcile_identity(
    identity: &Identity,
    recorded: &std::collections::HashMap<Id, neha::role::Role>,
) -> Result<(), ServerError> {
    let accounts = identity.account_ids().await?;
    for claim in identity.invitation_claims().await? {
        if recorded.contains_key(&claim) {
            identity.finalize_invitation(claim).await?;
        } else {
            identity.release_invitation(claim).await?;
        }
    }
    for account in &accounts {
        if !recorded.contains_key(account) {
            if identity.delegated_subject(*account).await?.is_some() {
                identity.forget_delegated_account(*account).await?;
            } else {
                identity.forget_account(*account).await?;
            }
        }
    }
    for account in recorded.keys() {
        if !accounts.contains(account) {
            return Err(ServerError::IdentityOutOfStep(format!(
                "the record names the User {account} but no account signs it in"
            )));
        }
    }
    let roles: Vec<(Id, neha::role::Role)> = recorded
        .iter()
        .map(|(account, role)| (*account, *role))
        .collect();
    identity.sync_roles(&roles).await?;

    Ok(())
}

/// Appends the invitation-change events a crash left unappended.
///
/// A create or revoke records its event command in the transaction that made
/// the change. A crash before the append leaves that notice behind; the start
/// appends the same event and forgets the notice, so no open client keeps a
/// stale pending invitation.
async fn flush_invitation_notices(
    store: &ProjectedStore,
    identity: &Identity,
) -> Result<(), ServerError> {
    for (command, event_command, author) in identity.pending_notices().await? {
        store
            .append(AppendRequest::new(
                event_command,
                format!("invitation-notice:{command}"),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(author),
                    serde_json::json!({}),
                )],
            ))
            .await?;
        // The projection holds nothing for this Presentation event, so the
        // record's readers get it from the subscription they open next.
        identity.clear_notice(command).await?;
    }

    Ok(())
}

/// Heals a pairing a crash left between its claim and its Computer's record.
///
/// `computer_add` claims the code, appends the Computer and its command result,
/// then finishes the claim by writing the machine's token. A crash between the
/// steps leaves one of two states, and this settles both before the Space
/// accepts connections:
///
/// - the claim has no recorded Computer: roll it back, so the code works again
///   and the machine keeps polling pending;
/// - the record has the Computer but the claim is not finished: write the
///   token, so the machine becomes approved and can authenticate.
async fn reconcile_pairings(server: &Arc<SpaceServer>) -> Result<(), ServerError> {
    for claim in server.identity.pairing_claims().await? {
        let recorded = {
            let state = server.state.read().map_err(|_| {
                ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
            })?;
            state
                .computers
                .get(&claim.computer)
                .is_some_and(|computer| computer.owner == claim.owner)
        };
        if recorded {
            if !claim.finalized
                && !server
                    .identity
                    .finalize_pairing(claim.owner, claim.computer)
                    .await?
            {
                tracing::warn!(
                    target: "neha::computer",
                    event = "computer.pairing.reconcile.failed",
                    computer_id = %claim.computer,
                    reason = "claim_vanished",
                    "a recorded Computer's pairing claim vanished while reconciling"
                );
            }
        } else {
            server
                .identity
                .release_pairing(claim.owner, claim.computer)
                .await?;
        }
    }

    Ok(())
}

/// Records the result a management command already committed.
///
/// The tool commits before the loop records `ActionFinished`. If the Space
/// stops between the two, the action reads as unknown and generic recovery
/// would fail a write that already landed. The deterministic command names
/// the answer; recording it lets the normal plan replay the step.
async fn record_recovered_management(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: crate::state::RunView,
) -> Result<crate::state::RunView, StoreError> {
    let actions: Vec<crate::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| {
            action.status == neha::record::ActionStatus::Unknown
                && action.server.is_none()
                && neha_loop::tools::is_space_management(&action.tool)
                && !neha_loop::tools::is_space_management_read(&action.tool)
        })
        .cloned()
        .collect();
    for action in actions {
        let command = Id::from_deterministic(0, &[b"space-tool", action.id.as_uuid().as_bytes()]);
        let Some(record) = store.command(command).await? else {
            continue;
        };
        // The record must be this call's own answer: the fingerprint binds the
        // id to the tool and its arguments.
        let Ok(neha_loop::tools::Call::Space(neha_loop::tools::SpaceCall::SpaceManagement(call))) =
            neha_loop::tools::parse(&action.tool, &action.arguments.to_string())
        else {
            continue;
        };
        let expected = crate::commands::space_management::tool_fingerprint(&call);
        if record.fingerprint != expected {
            continue;
        }
        let Some(result) = record.result else {
            continue;
        };
        let draft = EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "step": action.step,
                "action": action.id,
                "tool": action.tool,
                "server": serde_json::Value::Null,
                "status": neha::record::ActionStatus::Succeeded,
                "output": result.to_string(),
                "truncated": false,
                "omitted_bytes": 0,
                "shell": serde_json::Value::Null,
                "error": serde_json::Value::Null,
                "image": serde_json::Value::Null,
                "observation_required": false,
            }),
        )
        .acting(run.acting);
        record_startup_events(
            store,
            state,
            format!("run.action:{}", action.id),
            vec![draft],
        )
        .await?;
    }
    let refreshed = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?
        .runs
        .get(&run.id)
        .cloned();
    Ok(refreshed.unwrap_or(run))
}

/// Finishes runs the previous Space run left working.
///
/// A one-shot run is answered or failed; it is never silently dropped. The
/// Bot says the work was interrupted and the command that started the run
/// receives that failure as its result. This runs after the Space owns its
/// port and before it serves, so a start that cannot listen writes nothing.
async fn recover_interrupted(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
) -> Result<(), StoreError> {
    // A run whose action waited keeps waiting when its approval is undecided;
    // an allowed one is left for the pump to resume. Anything else that was
    // still running when the Space stopped is recovered from its record: the
    // pump replays the completed steps and verifies or refuses an action that
    // started and never returned. A record that cannot be replayed fails the
    // run here, with its own message, instead of being dropped or rerun.
    let interrupted: Vec<crate::state::RunView> = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        state
            .runs
            .values()
            .filter(|run| {
                run.status == crate::state::RunStatus::Running || resume_reason(run).is_some()
            })
            .filter(|run| !state.is_resumable(run))
            .cloned()
            .collect()
    };
    for run in interrupted {
        if run.quiet {
            // Quiet checks recover through their recorded Action in the run
            // pump. The generic Model-reply recovery would invent a Message.
            state
                .write()
                .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?
                .mark_recovered(run.id);
            continue;
        }
        // A management write records its own command before the loop records
        // the action's result. A stop in between leaves an action that already
        // happened; the command's result answers it so recovery resumes.
        let run = record_recovered_management(store, state, run).await?;
        // A run that stood aside resumes once no User can hold the screen it
        // waited for: control is live state and the previous Space process is
        // gone. Its first request reads the sentence the wait implies, and the
        // resume is recorded so a later restart reads the run as working.
        let resume = resume_reason(&run);
        #[cfg(test)]
        let plan = crate::runs::prepare_recovery_snapshot(
            store,
            state,
            &run,
            &commands::McpCatalog::default(),
            &std::collections::HashMap::new(),
        )
        .await;
        #[cfg(not(test))]
        let plan = commands::prepare_recovery(
            store,
            state,
            &run,
            &commands::McpCatalog::default(),
            &std::collections::HashMap::new(),
        )
        .await;
        match plan {
            Ok(plan) => {
                if let Some((reason, instruction)) = resume {
                    let draft = crate::screens::run_resumed_draft(&run, reason, instruction);
                    record_startup_events(
                        store,
                        state,
                        format!("run.resume:{}", run.id),
                        vec![draft],
                    )
                    .await?;
                }
                let mut state = state
                    .write()
                    .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
                if matches!(plan, RecoveryPlan::Final { .. }) {
                    state.mark_final_recovered(run.id);
                } else if resume.is_none() {
                    state.mark_recovered(run.id);
                }
            }
            Err(reason) => {
                fail_interrupted(store, state, &run, &reason).await?;
            }
        }
    }

    Ok(())
}

/// Appends and applies events a start records before it serves. Returns
/// whether the record took them.
async fn record_startup_events(
    store: &ProjectedStore,
    _state: crate::state::StateRef<'_>,
    key: String,
    drafts: Vec<EventDraft>,
) -> Result<bool, StoreError> {
    if drafts.is_empty() {
        return Ok(false);
    }
    let appended = store
        .append(AppendRequest::new(Id::new(), key, drafts))
        .await?;
    Ok(!appended.events.is_empty())
}

/// Why a run that stood aside resumes when the Space starts, and the sentence
/// its first request reads.
///
/// A wait for control is over at a start because control is live state; a
/// takeover the User declined resumes with the sentence that says so. A
/// takeover nobody answered stays waiting.
fn resume_reason(
    run: &crate::state::RunView,
) -> Option<(neha::record::RunResumeReason, &'static str)> {
    let waiting = run.waiting.as_ref()?;
    match waiting.reason {
        neha::record::RunWaitReason::Control => Some((
            if waiting.answer == Some(neha::record::TakeoverAnswer::TakeControl) {
                neha::record::RunResumeReason::TakeoverAccepted
            } else {
                neha::record::RunResumeReason::Control
            },
            crate::state::AFTER_CONTROL_NOTE,
        )),
        neha::record::RunWaitReason::Takeover => {
            (waiting.answer == Some(neha::record::TakeoverAnswer::NotNow)).then_some((
                neha::record::RunResumeReason::TakeoverDeclined,
                crate::state::TAKEOVER_DECLINED_NOTE,
            ))
        }
    }
}

/// Records an interrupted run the record cannot replay as failed.
async fn fail_interrupted(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    reason: &str,
) -> Result<(), StoreError> {
    let message = Id::new();
    let text = format!("I could not continue after the interruption: {reason}.");
    let error = format!("the Space stopped before the run finished: {reason}");
    let usage = known_usage(state, run.id);
    let drafts = vec![
        MessageDraft::bot_reply(run.bot, run.acting, run.chat, message, text.clone(), run.id)
            .into_draft(),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            serde_json::json!({
                "run": run.id,
                "status": crate::state::RunStatus::Failed,
                "reply": message,
                "usage": usage,
                "error": error,
            }),
        )
        .acting(run.acting),
    ];
    let mut request = AppendRequest::new(Id::new(), format!("recover:{}", run.id), drafts);
    if let Some((command, confirmation)) = crate::commands::maybe_settle_legacy_command(
        run.settles_command,
        run.command,
        serde_json::json!({
            "run": run.id,
            "message": run.message,
            "status": "failed",
            "reply": message,
            "text": text,
            "error": error,
        }),
    ) {
        request = request.with_confirmation(command, confirmation);
    }
    store.append(request).await?;

    Ok(())
}

#[cfg(test)]
mod projected_store_tests {
    use super::*;

    #[test]
    fn an_old_snapshot_recomputes_hosted_workspaces_without_rewriting_hot() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let computer = Id::new();
        let mut state = SpaceState::default();
        state.computers.insert(
            computer,
            serde_json::from_value(serde_json::json!({
                "id": computer,
                "owner": Id::new(),
                "kind": "hosted",
                "online": false,
                "workspace": "/old/snapshot/workspace",
                "name": "Old Desktop",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );
        let snapshot = serde_cbor_2::to_vec(&state).unwrap();
        let decoded: SpaceState = serde_cbor_2::from_slice(&snapshot).unwrap();

        let workspaces = migrate_legacy_hosted_workspaces(&home, &decoded, false, None).unwrap();

        assert_eq!(workspaces[&computer], home.workspace_dir(computer));
        assert_eq!(
            decoded.computers[&computer].workspace,
            "/old/snapshot/workspace"
        );
    }

    #[test]
    fn a_start_without_a_hosted_backend_installs_no_host_workspace_path() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let computer = Id::new();
        let mut state = SpaceState::default();
        state.computers.insert(
            computer,
            serde_json::from_value(json!({
                "id": computer,
                "owner": Id::new(),
                "kind": "hosted",
                "online": false,
                "workspace": "/old/snapshot/workspace",
                "name": "Offline Desktop",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );

        // `NEHA_WORKERS_DISABLED=true` on a worker-backed Local Space: no
        // worker runtime and no process-local sandbox, so no path is derived.
        let workspaces =
            hosted_workspace_overlay(&home, &state, HostedBackend::Missing, None).unwrap();

        assert!(
            workspaces.is_empty(),
            "no Hosted Workspace path exists without a backend"
        );
        assert!(
            !home.workspace_dir(computer).exists(),
            "startup must not create a host directory for a worker-backed Computer"
        );
    }

    #[test]
    fn startup_reconciliation_does_not_clone_the_full_state() {
        let source = include_str!("startup.rs");
        let start = source
            .find("async fn replay_record(")
            .expect("replay function");
        let end = source[start..]
            .find("/// Opens the services a start needs")
            .map(|offset| start + offset)
            .expect("end of replay function");
        assert!(
            !source[start..end].contains(".clone()"),
            "{}",
            &source[start..end]
        );
    }

    #[tokio::test]
    async fn startup_cleanup_leaves_legacy_sessions_untouched_for_delegated_identities() {
        let directory = tempfile::tempdir().unwrap();
        let identity = Identity::open(&Home::open(directory.path()).unwrap())
            .await
            .unwrap();
        let account = identity
            .create_delegated_account(
                crate::server::DELEGATED_ISSUER,
                "unrecorded-subject",
                "Unrecorded",
                neha::role::Role::Member,
            )
            .await
            .unwrap();
        let session = Id::new();
        sqlx::query(
            "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES (?, ?, ?, 'browser', '', 0, 0)",
        )
        .bind(session.to_string())
        .bind([7_u8; 32].as_slice())
        .bind(account.id.to_string())
        .execute(crate::identity::sqlite::test_support::pool(&identity))
        .await
        .unwrap();

        reconcile_identity(&identity, &std::collections::HashMap::new())
            .await
            .unwrap();

        assert!(identity.account_ids().await.unwrap().is_empty());
        let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
            .fetch_one(crate::identity::sqlite::test_support::pool(&identity))
            .await
            .unwrap();
        assert_eq!(
            sessions, 1,
            "delegated cleanup must not touch Space Sessions"
        );

        let (local, _) = identity
            .create_invited(Id::new(), "Local", "correct horse battery")
            .await
            .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions WHERE account_id = ?")
                .bind(local.id.to_string())
                .fetch_one(crate::identity::sqlite::test_support::pool(&identity))
                .await
                .unwrap()
                > 0
        );
        reconcile_identity(&identity, &std::collections::HashMap::new())
            .await
            .unwrap();
        let local_sessions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE account_id = ?")
                .bind(local.id.to_string())
                .fetch_one(crate::identity::sqlite::test_support::pool(&identity))
                .await
                .unwrap();
        assert_eq!(
            local_sessions, 0,
            "Local cleanup still deletes its Sessions"
        );
    }

    #[tokio::test]
    async fn the_command_plane_and_projected_store_share_one_state() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());

        assert!(Arc::ptr_eq(&server.store, &server.plane.store));
        assert!(Arc::ptr_eq(&server.store.shared_state(), &server.state));
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_the_command_plane_and_projected_store_share_one_state() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let space = Id::new();
        let server = Arc::new(
            SpaceServer::open_postgres_for_test(
                Home::open(directory.path().join(space.to_string())).unwrap(),
                (*pool).clone(),
                control,
                space,
            )
            .await
            .unwrap(),
        );

        assert!(Arc::ptr_eq(&server.store, &server.plane.store));
        assert!(Arc::ptr_eq(&server.store.shared_state(), &server.state));
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[tokio::test]
    async fn metrics_and_diagnostics_use_projected_run_rows() {
        struct RestoreToken;
        impl Drop for RestoreToken {
            fn drop(&mut self) {
                crate::metrics::restore_token_for_test();
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let database = home.db_path();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());
        crate::metrics::set_token_for_test(Some("projection-metrics-token"));
        let _restore = RestoreToken;
        let pool = sqlx::SqlitePool::connect(database.to_str().unwrap())
            .await
            .unwrap();
        let chat = Id::new();
        let bot = Id::new();
        let acting = Id::new();
        let mut runs = Vec::new();
        for index in (0_usize..12).rev() {
            let run = Id::new();
            runs.push((index, run));
            let status = [
                "queued",
                "running",
                "waiting",
                "succeeded",
                "failed",
                "cancelled",
            ][index % 6];
            sqlx::query(
                "INSERT INTO proj_runs (\
                     run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,\
                     status, started_seq, seq, usage_seq, cwd_writable, usage_uncached_input,\
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning,\
                     steps_json, actions_json, plan_json, delivered\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'user', 0, ?, ?, ?, ?, 0, 1, 2, 3, 4, 5, \
                           '[]', '[]', '[]', 0)",
            )
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(status)
            .bind(if index % 2 == 0 {
                Some((index + 1) as i64)
            } else {
                None
            })
            .bind((index + 1) as i64)
            .bind(i64::from(index % 2 == 0))
            .execute(&pool)
            .await
            .unwrap();
        }
        for decided in [None, None, Some(0_i64)] {
            sqlx::query(
                "INSERT INTO proj_approvals (\
                     approval_id, run_id, chat_id, bot_id, action_id, tool, summary, reason,\
                     decided, expired, seq, handoff, card_json\
                 ) VALUES (?, ?, ?, ?, ?, 'shell', 'summary', 'rule', ?, 0, 1, 0, '{}')",
            )
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(Id::new().to_string())
            .bind(decided)
            .execute(&pool)
            .await
            .unwrap();
        }
        runs.reverse();

        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer projection-metrics-token"),
        );
        // `/metrics` reads only Run status counts; it must not depend on the
        // diagnostics-only Approval and recent-Run queries.
        sqlx::query("ALTER TABLE proj_approvals RENAME TO proj_approvals_saved")
            .execute(&pool)
            .await
            .unwrap();
        let response = metrics(State(server.clone()), axum::http::Method::GET, headers).await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        let gauge = |name: &str| {
            body.lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(' ')?;
                    (key == name).then(|| value.parse::<u64>().unwrap())
                })
                .unwrap()
        };
        assert_eq!(gauge("neha_runs_queued"), 2);
        assert_eq!(gauge("neha_runs_running"), 2);
        assert_eq!(gauge("neha_runs_waiting"), 2);
        sqlx::query("ALTER TABLE proj_approvals_saved RENAME TO proj_approvals")
            .execute(&pool)
            .await
            .unwrap();

        let account = crate::identity::Account {
            id: Id::new(),
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let session = crate::identity::Session {
            id: Id::new(),
            kind: "test".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
        };
        let Json(report) = diagnostics(State(server.clone()), Authed { account, session })
            .await
            .unwrap();
        assert_eq!(report["counts"]["accounts"], 0);
        assert_eq!(report["counts"]["bots"], 0);
        assert_eq!(report["counts"]["chats"], 0);
        assert_eq!(
            report["counts"]["runs"],
            json!({"queued": 2, "running": 2, "waiting": 2})
        );
        assert_eq!(report["counts"]["approvals_pending"], 2);
        let recent = report["recent_runs"].as_array().unwrap();
        assert_eq!(recent.len(), 10);
        for (position, row) in recent.iter().enumerate() {
            let expected = 12 - position;
            assert_eq!(row["queued_seq"], expected.to_string());
            assert_eq!(
                row["run"],
                runs.iter()
                    .find(|(index, _)| *index + 1 == expected)
                    .unwrap()
                    .1
                    .to_string()
            );
        }
        assert_eq!(recent[0]["usage"]["output"], 4);
        assert_eq!(recent[1]["usage"]["output"], 4);
        pool.close().await;
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[tokio::test]
    async fn sqlite_recent_run_index_is_recreated_idempotently() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let index_count = || async {
            let pool = sqlx::SqlitePool::connect(home.db_path().to_str().unwrap())
                .await
                .unwrap();
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'index' AND name = 'proj_runs_seq_desc'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            pool.close().await;
            count
        };
        let store = Store::open(&home).await.unwrap();
        assert_eq!(index_count().await, 1);
        {
            let pool = sqlx::SqlitePool::connect(home.db_path().to_str().unwrap())
                .await
                .unwrap();
            sqlx::query("DROP INDEX proj_runs_seq_desc")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        store.close().await.unwrap();
        let store = Store::open(&home).await.unwrap();
        assert_eq!(index_count().await, 1);
        store.close().await.unwrap();
        let store = Store::open(&home).await.unwrap();
        assert_eq!(index_count().await, 1);
        store.close().await.unwrap();
    }
}

#[cfg(test)]
mod startup_private_roots_tests {
    use super::*;

    #[tokio::test]
    async fn a_prepared_start_carries_the_resolved_credential_roots() {
        let startup = prepare_start_with(0, None, None)
            .await
            .expect("a prepared start");
        let root = PathBuf::from("/credential/root");
        let startup =
            startup.with_private_roots(crate::config::PrivateRoots::resolved([root.clone()], true));

        assert_eq!(startup.private_roots_for_test(), &[root]);
    }

    #[test]
    fn an_incomplete_credential_fence_refuses_a_host_native_stdio_policy() {
        let local =
            DeploymentPolicy::resolve(DeploymentMode::Local, false, None, false, false, Some(1))
                .expect("a Local policy");
        assert!(local.security.allow_stdio_mcp);
        assert!(
            SpaceServer::require_complete_private_roots(
                &local,
                &crate::config::PrivateRoots::resolved([], false)
            )
            .is_err(),
            "a Local Space with an unresolved credential root does not start"
        );
        assert!(
            SpaceServer::require_complete_private_roots(
                &local,
                &crate::config::PrivateRoots::resolved([], true)
            )
            .is_ok()
        );
        assert!(
            SpaceServer::require_complete_private_roots(
                &local,
                &crate::config::PrivateRoots::default()
            )
            .is_ok(),
            "an in-process start that does not manage credentials keeps its behavior"
        );

        let worker_backed = DeploymentPolicy::resolve(
            DeploymentMode::Standalone,
            false,
            None,
            true,
            false,
            Some(1),
        )
        .expect("a Worker-backed Hosted policy");
        assert!(!worker_backed.security.allow_stdio_mcp);
        assert!(
            SpaceServer::require_complete_private_roots(
                &worker_backed,
                &crate::config::PrivateRoots::resolved([], false)
            )
            .is_ok(),
            "a deployment without a host-native stdio sandbox has no fence to complete"
        );
    }
}
