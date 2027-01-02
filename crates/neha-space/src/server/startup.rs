//! Space open, startup recovery, observability, and crash recovery.
//!
//! The module keeps the open and recovery order in one place; the server root
//! owns the shared types, and `space::start` owns listener binding and the
//! public start entry points.

use neha_space_api::endpoints as ep;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, State};
use axum::http::header::HeaderValue;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_LENGTH, ETAG, IF_NONE_MATCH, RETRY_AFTER};
use axum::http::{Method, Request, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use bytes::Bytes;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::json;
use subtle::ConstantTimeEq as _;
use tokio::sync::OwnedSemaphorePermit;

/// Waits until one flush-completion watch flag turns true, bounded by
/// `timeout`.
async fn wait_for_flush_flag(flag: &tokio::sync::watch::Sender<bool>, timeout: Duration) {
    if *flag.borrow() {
        return;
    }
    let mut receiver = flag.subscribe();
    let _ = tokio::time::timeout(timeout, async {
        while !*receiver.borrow() {
            if receiver.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
}

use crate::catalog::{CatalogCache, CatalogStore};
use crate::channel::copy::{
    RESTART_STALE_PAUSE_REASON, RESTART_STORM_PAUSE_REASON, stopped_before_finish_error,
};
use crate::commands;
use crate::commands::plane::CommandPlane;
use crate::computer::HostedBackend;
use crate::computer_link::ComputerLinks;
use crate::computer_updates::{
    ArtifactOutcome, DesktopFile, DesktopOutcome, ReadStream, TicketError, UpdateError,
    ticket_from_request,
};
use crate::config::{
    Config, DatabasePlan, DeploymentMode, DeploymentPlan, DeploymentPolicy, SecurityPolicy,
    Storage, WorkerPlan,
};
use crate::identity::ticket::{self, PairLimiter};
use crate::local::LocalSandboxRoot;
use crate::secrets::Secrets;
use crate::state::SharedRuntime;
use neha_blob::blobs::Blobs;
use neha_bot::run::{
    RESTART_UNKNOWN_TIER1_MARKER, RESTART_UNKNOWN_TIER2_MARKER, RecoveryPlan, RestartStepClosure,
    RunDeps, RunQueue, a_write_can_be_verified, known_usage, plan_restart_step_closure,
    restart_recovered_counts, restart_unknown_tier1_output, restart_unknown_tier2_output,
};
use neha_loop::tools::{RestartSafety, restart_safety};
use neha_model_client::ModelClient;
use neha_net::proxy::ProxyConfig;
use neha_record::conversation::drafts::MessageDraft;
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store, StoreError};

/// Outbound Worker Computer channel routes that must always use the direct TCP
/// peer and never trust `X-Forwarded-For` or internal Gateway control signatures.
const WORKER_PROXY_EXEMPT_PATHS: &[&str] = &[ep::COMPUTER_SOCKET, ep::COMPUTER_SCREEN];

use super::client::shell_recovery;
use super::sessions::logout_space;
use super::*;

use super::backend::Backend;

#[cfg(feature = "postgres")]
mod postgres;

#[cfg(feature = "postgres")]
type ClusterNodeHandle = Arc<neha_record_sql::postgres::cluster::ClusterNode>;
#[cfg(not(feature = "postgres"))]
type ClusterNodeHandle = Arc<std::convert::Infallible>;
#[cfg(feature = "postgres")]
type DatabaseSelection = Option<neha_record_sql::postgres::Database>;
#[cfg(not(feature = "postgres"))]
type DatabaseSelection = Option<()>;

/// Removes stale Space export artifacts left under `<home>/tmp` by a prior crash.
///
/// Only touches entries matching `export-*.tar.gz` or `.export-staging-*` inside a
/// real (non-symlink) `tmp` directory, leaving every other scratch path untouched.
fn sweep_stale_export_tmp(home: &Home) {
    let tmp_dir = home.root().join("tmp");
    if !is_real_directory(&tmp_dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&tmp_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let path = entry.path();
        if name.starts_with("export-") && name.ends_with(".tar.gz") {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_file() || meta.file_type().is_symlink() {
                let _ = std::fs::remove_file(&path);
            }
        } else if name.starts_with(".export-staging-") {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

/// Returns whether `path` is a directory and not a symlink.
fn is_real_directory(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| !metadata.file_type().is_symlink() && metadata.is_dir())
        .unwrap_or(false)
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
/// identity, and move any Workspace written before one root per Computer existed.
async fn replay_record(
    home: &Home,
    store: &ProjectedStore,
    runtime: &SharedRuntime,
    identity: &Identity,
    hosted: HostedBackend,
    space_id: Option<&str>,
) -> Result<(), ServerError> {
    settle_board_tasks(store).await?;
    let recorded = {
        let shared = store.shared_state();
        let state = shared.read().map_err(|_| {
            ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
        })?;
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
        let workspaces = hosted_workspace_overlay(home, &state, hosted, space_id);
        runtime
            .lock()
            .map_err(|_| {
                ServerError::Store(StoreError::Corrupt(
                    "the runtime state is locked".to_owned(),
                ))
            })?
            .hosted_workspaces = workspaces;
    }
    Ok(())
}

/// Settles the Board Tasks whose bound Run ended before the restart, and holds
/// the ones a live path can still settle.
///
/// No record event ends a Run that the restart interrupted, so a Task whose
/// binding is gone or terminal is settled here with real events: Hot state,
/// the projection, and a replay then agree. A Task whose Thread still holds a
/// working Run, a waiting Run, or an undelivered answer keeps its claim, and
/// the queue finishes the work after the restart. The decision itself is the
/// Board's one continuation rule.
async fn settle_board_tasks(store: &ProjectedStore) -> Result<(), ServerError> {
    let bound_tasks = store
        .reader()
        .bound_tasks(None, None)
        .await
        .map_err(ServerError::Store)?;
    let tasks = {
        let shared = store.shared_state();
        let state = shared.read().map_err(|_| {
            ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
        })?;
        bound_tasks
            .into_iter()
            .filter(|task| {
                crate::board::is_bound_task(task)
                    && neha_record::state::StateAccess::is_threaded_container(&*state, task.group)
            })
            .collect::<Vec<_>>()
    };
    if tasks.is_empty() {
        return Ok(());
    }
    let missing_runs = tasks
        .iter()
        .filter_map(|task| task.active_run)
        .filter(|run| {
            let shared = store.shared_state();
            let state = shared.read().ok();
            state.is_none_or(|state| !state.runs.contains_key(run))
        })
        .collect::<Vec<_>>();
    let projected = if missing_runs.is_empty() {
        HashMap::new()
    } else {
        store
            .reader()
            .runs_by_ids(&missing_runs)
            .await
            .map_err(ServerError::Store)?
            .runs
            .into_iter()
            .map(|snapshot| (snapshot.run.id, snapshot.run.status))
            .collect()
    };
    for task in tasks {
        let snapshot = crate::board::snapshot(
            store.backend(),
            &store.shared_state(),
            &task,
            &crate::board::Batch::default(),
            &projected,
        )
        .await
        .map_err(ServerError::Store)?;
        let steps = crate::board::continuation_steps(&snapshot);
        if steps.is_empty() {
            continue;
        }
        let mut drafts = crate::board::continuation_drafts(&task, &steps, snapshot.honest_writable)
            .map_err(ServerError::Store)?;
        // A settling Task ends every live participant of its claim with it.
        if steps
            .iter()
            .any(|step| matches!(step, crate::board::Step::Settle { .. }))
        {
            let shared = store.shared_state();
            let ending_ids: Vec<Id> = {
                let state = shared.read().map_err(|_| {
                    ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
                })?;
                snapshot.chain.ending_runs(&state)
            };
            let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
                &store.reader(),
                &shared,
                &ending_ids,
            )
            .await?;
            let state = shared.read().map_err(|_| {
                ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
            })?;
            drafts.extend(crate::board::cascade_drafts(
                &state,
                &snapshot.chain,
                &pending_approvals,
            ));
        }
        store
            .append(AppendRequest::new(
                Id::new(),
                format!("board.task.recover:{}", task.task),
                drafts,
            ))
            .await
            .map_err(ServerError::Store)?;
    }
    Ok(())
}

/// Builds the process-local Hosted Workspace overlay one start installs.
///
/// A deployment with neither a worker runtime nor a process-local sandbox has
/// no backend that holds a Hosted Computer's files. Its overlay stays empty so
/// no command can derive, clear, or delete a host directory that merely shares
/// the Computer identifier. Hosted views always name the layout's root; a
/// Worker-backed deployment normalizes the view paths but leaves every file to
/// the Supervisor.
fn hosted_workspace_overlay(
    home: &Home,
    state: &SpaceState,
    hosted: HostedBackend,
    space_id: Option<&str>,
) -> HashMap<Id, PathBuf> {
    let worker_backed = match hosted {
        HostedBackend::Missing => return HashMap::new(),
        HostedBackend::Worker => true,
        HostedBackend::Local => false,
    };
    state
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
        .collect()
}

/// Opens the services a start needs once the record is readable.
#[allow(clippy::too_many_arguments)]
async fn open_services(
    home: &Home,
    store: &ProjectedStore,
    public_url: Option<&str>,
    relay_url: Option<String>,
    shared: Option<&crate::transport::SharedTransport>,
    security: SecurityPolicy,
    deployment: DeploymentMode,
    kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
    secret_durability: crate::secrets::SecretDurability,
) -> Result<(Arc<Secrets>, Arc<crate::push::Push>, Arc<ModelClient>), ServerError> {
    let record = store.record();
    let secrets = Arc::new(
        Secrets::load_with_kek_and_durability(
            home,
            record.clone(),
            store.space_scope().to_owned(),
            deployment,
            kek,
            secret_durability,
        )
        .await?,
    );
    let push_contact = public_url
        .map(str::to_owned)
        .unwrap_or_else(|| "mailto:neha@localhost".to_owned());
    let push = match shared {
        Some(shared) => {
            crate::push::Push::with_lazy_http(
                record,
                Arc::clone(&secrets),
                push_contact,
                shared.push_http_slot(),
            )
            .await
        }
        None => crate::push::Push::open(record, Arc::clone(&secrets), push_contact).await,
    };
    push.set_relay_url(relay_url);
    let model = match shared {
        Some(shared) => shared.model_client(),
        #[cfg(any(test, feature = "test-support"))]
        None => Arc::new(ModelClient::fast_retry_with_policy(security)?),
        #[cfg(not(any(test, feature = "test-support")))]
        None => Arc::new(ModelClient::new(security)?),
    };

    Ok((secrets, push, model))
}

/// Collects credential and machine-configuration paths from a caller-supplied
/// environment lookup that a served UI root must never overlap.
///
/// `NEHA_CREDENTIAL` names a credential file whose containing directory must
/// stay hidden from static UI serving; `NEHA_COMPUTER_HOME` names the daemon's
/// machine configuration directory (`computer.json`).
pub(crate) fn protected_ui_paths_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(credential) = lookup("NEHA_CREDENTIAL").map(PathBuf::from) {
        let parent = match credential.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            Some(_) => PathBuf::from("."),
            None => credential.clone(),
        };
        paths.push(parent);
        if paths.last() != Some(&credential) {
            paths.push(credential);
        }
    }
    if let Some(computer_home) = lookup("NEHA_COMPUTER_HOME").map(PathBuf::from) {
        paths.push(computer_home);
    }
    paths
}

/// Collects protected UI overlap paths from `NEHA_CREDENTIAL` and
/// `NEHA_COMPUTER_HOME` in the process environment.
#[doc(hidden)]
#[must_use]
pub fn protected_ui_paths_from_env() -> Vec<PathBuf> {
    protected_ui_paths_from_lookup(|name| std::env::var_os(name))
}

/// Reads the internal origin worker-backed Hosted Computers reach this Space
/// at (`NEHA_BOT_SPACE_URL`), when the deployment configures one.
#[doc(hidden)]
#[must_use]
pub fn worker_space_url_from_env() -> Option<String> {
    worker_space_url_from_lookup(&mut |name| std::env::var_os(name))
}

fn worker_space_url_from_lookup(
    lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<String> {
    lookup("NEHA_BOT_SPACE_URL")
        .and_then(|value| value.into_string().ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The host and start options one Space open takes.
#[doc(hidden)]
pub struct SpaceOptions {
    /// The home this Space opens.
    pub home: Home,
    #[cfg(test)]
    fail_archive_preload: bool,
    /// The browser client to serve, when this Space serves one.
    pub ui: Option<PathBuf>,
    /// The limit one Computer action may take.
    pub tool_timeout: Duration,
    /// The public origin the browser uses, when this Space has one.
    pub public_url: Option<String>,
    /// The external HTTPS origin a Local Space also serves, when its operator
    /// configured a trusted TLS proxy in front of it.
    pub external_origin: Option<String>,
    /// The Hosted Computer worker mode resolved for this deployment.
    pub workers: WorkerPlan,
    /// The trusted-proxy policy of this deployment.
    pub proxy: ProxyConfig,
    /// The preloaded deployment KEK, when envelope encryption is active.
    pub kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
    /// Whether this process runs inside the Space container image.
    pub containerized: bool,
    /// Pre-parsed database plan for standalone opens, avoiding env re-reads.
    pub database_plan: Option<DatabasePlan>,
    /// Credential and machine-configuration paths a served UI root must never
    /// overlap, populated from `NEHA_CREDENTIAL` and `NEHA_COMPUTER_HOME`.
    pub protected_ui_paths: Vec<PathBuf>,
    /// The internal origin worker-backed Hosted Computers reach this Space at
    /// (`NEHA_BOT_SPACE_URL`), when the deployment configures one.
    pub worker_space_url: Option<String>,
    /// Permits opening a Standalone or Cluster Space on SQLite in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub allow_sqlite_cluster: bool,
    /// Admits loopback Web Push delivery endpoints for a test Space with a
    /// fake device beside it.
    #[cfg(any(test, feature = "test-support"))]
    pub allow_loopback_push: bool,
    /// Opens local SQLite stores and master-key creation with fast test
    /// durability (`PRAGMA synchronous = OFF`, skipping master-key `sync_all`)
    /// for disposable test Spaces.
    #[cfg(any(test, feature = "test-support"))]
    pub fast_sqlite_for_test: bool,
    /// The clock unattended waits, expiry, presence, token lifetimes, and
    /// background backoff read.
    pub clock: Arc<dyn neha_record::clock::Clock>,
    /// Explicit Bearer token override for `GET /metrics` (`None` reads
    /// `NEHA_METRICS_TOKEN`, `Some(None)` disables it, `Some(Some(t))` sets it).
    pub metrics_token: Option<Option<String>>,
    /// The Hosting-only seams, present when a Hosting process opens this Space.
    pub delegated: Option<DelegatedSpaceOptions>,
}

impl SpaceOptions {
    /// Options with explicit home, worker plan, and proxy configuration,
    /// without reading environment variables.
    #[must_use]
    pub fn new(home: Home, workers: WorkerPlan, proxy: ProxyConfig) -> Self {
        Self {
            home,
            #[cfg(test)]
            fail_archive_preload: false,
            ui: None,
            tool_timeout: neha_computer::local::DEFAULT_TIMEOUT,
            public_url: None,
            external_origin: None,
            workers,
            proxy,
            kek: None,
            containerized: false,
            database_plan: None,
            protected_ui_paths: Vec::new(),
            worker_space_url: None,
            #[cfg(any(test, feature = "test-support"))]
            allow_sqlite_cluster: false,
            #[cfg(any(test, feature = "test-support"))]
            allow_loopback_push: false,
            #[cfg(any(test, feature = "test-support"))]
            fast_sqlite_for_test: false,
            clock: Arc::new(crate::clock::SystemClock),
            metrics_token: None,
            delegated: None,
        }
    }

    /// Options built from an already-validated [`DeploymentPlan`], without
    /// reading deployment environment variables.
    #[must_use]
    pub fn from_plan(home: Home, plan: &DeploymentPlan) -> Self {
        let mut options = Self::new(home, plan.workers.clone(), plan.proxy.for_delegated_space());
        options.kek = plan.kek.clone();
        options.containerized = plan.containerized;
        options.database_plan = Some(plan.database.clone());
        options.protected_ui_paths = protected_ui_paths_from_env();
        options
    }

    /// Sets the preloaded deployment KEK for this Space open.
    #[must_use]
    pub fn with_kek(mut self, kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>) -> Self {
        self.kek = kek;
        self
    }

    /// Options for a Space that reads its deployment settings once from the environment.
    pub(crate) fn from_env(home: Home) -> Result<Self, ServerError> {
        Self::from_env_lookup(home, |name| std::env::var_os(name))
    }

    /// Options for a Space built from a caller-supplied environment lookup.
    pub fn from_env_lookup(
        home: Home,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ServerError> {
        let deployment = DeploymentMode::from_env_lookup(&mut lookup)?;
        let proxy = ProxyConfig::from_env_lookup(deployment, &mut lookup)
            .map_err(ServerError::TrustedProxies)?;
        let workers = WorkerPlan::from_parts(
            crate::workers::WorkerConfig::from_env_lookup(&mut lookup)
                .map_err(|error| ServerError::Config(crate::config::ConfigError::Invalid(error)))?,
            crate::workers::workers_disabled_from_lookup(&mut lookup),
        );
        let kek = if deployment == DeploymentMode::Local {
            None
        } else {
            neha_crypto::kek::from_env_lookup(&mut lookup)
                .map_err(crate::secrets::SecretsError::from)?
        };
        let containerized = crate::config::containerized_from_lookup(&mut lookup);
        let protected_ui_paths = protected_ui_paths_from_lookup(&mut lookup);
        let worker_space_url = worker_space_url_from_lookup(&mut lookup);
        #[cfg(any(test, feature = "test-support"))]
        let allow_sqlite_cluster = lookup("NEHA_TEST_ALLOW_SQLITE_CLUSTER").is_some();
        Ok(Self {
            home,
            ui: None,
            tool_timeout: neha_computer::local::DEFAULT_TIMEOUT,
            public_url: None,
            external_origin: None,
            workers,
            proxy,
            kek,
            containerized,
            database_plan: None,
            protected_ui_paths,
            worker_space_url,
            #[cfg(test)]
            fail_archive_preload: false,
            #[cfg(any(test, feature = "test-support"))]
            allow_sqlite_cluster,
            #[cfg(any(test, feature = "test-support"))]
            allow_loopback_push: false,
            #[cfg(any(test, feature = "test-support"))]
            fast_sqlite_for_test: false,
            clock: Arc::new(crate::clock::SystemClock),
            metrics_token: None,
            delegated: None,
        })
    }

    /// Builds environment-derived options for an integration fixture.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_env_for_test(home: Home) -> Result<Self, ServerError> {
        Self::from_env(home)
    }
}

/// The seams and overrides a Hosting process passes to one delegated Space.
#[doc(hidden)]
pub struct DelegatedSpaceOptions {
    /// The Control Plane's session authority.
    pub authority: Arc<dyn super::SessionAuthority>,
    /// The Control Plane's Space directory.
    pub directory: Arc<dyn super::SpaceDirectory>,
    /// The Space's identifier in the Control Plane.
    pub space_id: Option<String>,
    /// The Hosting deployment's policy.
    pub policy: DeploymentPolicy,
    /// The Cluster node this runtime joined, when it runs under PostgreSQL.
    pub cluster_node: Option<ClusterNodeHandle>,
    /// The database the Hosting process opened for this Space.
    pub database: DatabaseSelection,
    /// The record's Space identifier, when it is not derived from the database.
    pub space_id_override: Option<Id>,
    /// The Storage the Control Plane assigned this Space.
    pub storage: Option<Storage>,
    /// The Hosting process's shared transport, when Spaces share one.
    pub shared: Option<Arc<crate::transport::SharedTransport>>,
    /// The Deployment Models seam, when the Control Plane serves Models.
    pub models: Option<Arc<dyn super::DelegatedModels>>,
    /// The Deployment's plugin settings seam, when this Space runs under a
    /// Hosting process.
    pub deployment_plugins: Option<Arc<dyn super::DeploymentPlugins>>,
    /// The Deployment's feature flag seam, when this Space runs under Hosting.
    pub deployment_flags: Option<Arc<dyn super::DeploymentFlags>>,
    /// The Control Plane Hosted Compute pricing seam, when this deployment
    /// bills worker run time. Absent for a Local deployment, which is free.
    pub hosted_compute: Option<Arc<dyn super::HostedComputePricing>>,
}

/// Installs the Workspace archive policy on one Store before projection
/// replay can compute any wakeup deadline.
fn apply_workspace_archive_policy(
    store: &neha_record_sql::store::Store,
    policy: crate::config::WorkspaceArchivePolicy,
    always_on: bool,
) {
    store.set_workspace_archive_idle_days(policy.idle_days);
    store.set_workspace_archive_enabled(policy.enabled && !always_on);
}

/// Refuses a public-pages origin that would also address the Space's own
/// listener or any deployment browser host: the public route is the one
/// place anonymous requests are served, so it must never share a Host (or a
/// cookie boundary) with the signed-in root domain or a Space subdomain.
fn validate_public_pages_origin(
    public_pages: &crate::config::PublicPagesConfig,
    policy: &crate::config::DeploymentPolicy,
    browser_host: &str,
    public_url: Option<&str>,
) -> Result<(), crate::config::ConfigError> {
    let Some(origin) = public_pages.origin.as_deref() else {
        return Ok(());
    };
    let public = reqwest::Url::parse(origin).map_err(|_| {
        crate::config::ConfigError::Invalid(
            "public_pages.origin must be an http:// or https:// origin".to_owned(),
        )
    })?;
    // Cookie identity ignores ports and schemes. A public Page origin on the
    // same host would therefore share the Space's cookie boundary.
    let host = |url: &reqwest::Url| url.host_str().map(str::to_ascii_lowercase);
    let collision = if let Some(public_url) = public_url {
        reqwest::Url::parse(public_url)
            .ok()
            .and_then(|space| (host(&space) == host(&public)).then_some(true))
            .unwrap_or(false)
    } else {
        public
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case(browser_host))
    };
    if collision {
        return Err(crate::config::ConfigError::Invalid(
            "public_pages.origin must differ from the Space's public origin".to_owned(),
        ));
    }
    let deployment_host = public_url
        .and_then(|value| reqwest::Url::parse(value).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| browser_host.to_owned());
    match &policy.address_mode {
        // Every `<address>.<domain>` host carries a Space's signed-in routes,
        // and the root domain carries the Console's, so the public origin
        // must stay outside both namespaces.
        crate::config::AddressMode::Subdomain { domain } => {
            crate::config::PublicPagesConfig::check_origin_isolation(origin, domain, true)
                .map_err(crate::config::ConfigError::Invalid)?;
        }
        crate::config::AddressMode::SingleOrigin { .. } => {
            crate::config::PublicPagesConfig::check_origin_isolation(
                origin,
                &deployment_host,
                false,
            )
            .map_err(crate::config::ConfigError::Invalid)?;
        }
    }
    Ok(())
}

/// Refuses an archive-enabled start that has no store to archive into or no
/// Supervisor to release the volumes it owns.
fn validate_workspace_archive_start(
    policy: crate::config::WorkspaceArchivePolicy,
    storage: &Storage,
    has_supervisor: bool,
) -> Result<(), crate::config::ConfigError> {
    if !policy.is_active() {
        return Ok(());
    }
    if !matches!(storage, Storage::S3(_)) {
        return Err(crate::config::ConfigError::Invalid(
            "NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS requires an S3 File store".to_owned(),
        ));
    }
    if !has_supervisor {
        return Err(crate::config::ConfigError::Invalid(
            "NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS requires a Worker Supervisor".to_owned(),
        ));
    }
    Ok(())
}

/// Loads the configured workday calendar override file and installs it.
///
/// The start continues with the built-in table and the Monday-to-Friday
/// fallback beyond it when the file is invalid; the operator fixes the file
/// and restarts.
fn apply_workday_calendar_overrides(configured: Option<&std::ffi::OsStr>) {
    if neha::workday_calendar::overrides_installed() {
        return;
    }
    let Some(path) = configured.filter(|path| !path.is_empty()) else {
        return;
    };
    match read_workday_calendar_overrides(Path::new(path)) {
        Ok(overrides) => {
            neha::workday_calendar::install_overrides(overrides);
        }
        Err(error) => warn_workday_calendar_override(&error),
    }
}

/// Reads and strictly validates one workday calendar override file.
fn read_workday_calendar_overrides(
    path: &Path,
) -> Result<neha::workday_calendar::CalendarOverrides, String> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        format!(
            "cannot read workday calendar override file {}: {error}",
            path.display()
        )
    })?;
    neha::workday_calendar::CalendarOverrides::parse(&text)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Warns about a configured workday calendar override that failed to load.
fn warn_workday_calendar_override(error: &str) {
    tracing::warn!(
        target: "neha::startup",
        event = "workday_calendar.override_invalid",
        error = %error,
        "NEHA_WORKDAY_CALENDARS could not be loaded; workdays beyond 2027 follow Monday to Friday until the file is fixed"
    );
}

impl SpaceServer {
    /// Opens a home and prepares its invitation when it has no account.
    pub async fn open(home: Home) -> Result<Self, ServerError> {
        Self::open_with(SpaceOptions::from_env(home)?).await
    }

    /// Opens a delegated Space under the Hosting process's Pod membership.
    pub(crate) async fn open_delegated(options: SpaceOptions) -> Result<Self, ServerError> {
        let server = Self::open_with(options).await?;
        let authority = server
            .public_url
            .as_deref()
            .and_then(authority_of)
            .unwrap_or_else(|| server.browser_host.clone());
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

    /// The one constructor every open path goes through.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub async fn open_with(options: SpaceOptions) -> Result<Self, ServerError> {
        Box::pin(Self::open_with_inner(options)).await
    }

    /// The one constructor every open path goes through.
    #[cfg(not(feature = "test-support"))]
    pub(crate) async fn open_with(options: SpaceOptions) -> Result<Self, ServerError> {
        Box::pin(Self::open_with_inner(options)).await
    }

    async fn open_with_inner(options: SpaceOptions) -> Result<Self, ServerError> {
        let SpaceOptions {
            mut home,
            #[cfg(test)]
            fail_archive_preload,
            ui,
            tool_timeout,
            public_url,
            external_origin,
            workers,
            proxy,
            kek,
            containerized,
            database_plan,
            protected_ui_paths,
            #[cfg(any(test, feature = "test-support"))]
            allow_sqlite_cluster,
            #[cfg(any(test, feature = "test-support"))]
            allow_loopback_push,
            #[cfg(any(test, feature = "test-support"))]
            fast_sqlite_for_test,
            clock,
            metrics_token,
            worker_space_url,
            delegated,
        } = options;
        apply_workday_calendar_overrides(
            std::env::var_os(neha::workday_calendar::WORKDAY_CALENDARS_ENV).as_deref(),
        );
        let (
            authority,
            directory,
            space_id,
            policy,
            _cluster_node,
            _database_override,
            _space_id_override,
            storage_override,
            shared,
            models,
            deployment_plugins,
            deployment_flags,
            hosted_compute,
        ) = match delegated {
            Some(delegated) => (
                delegated.authority,
                delegated.directory,
                delegated.space_id,
                delegated.policy,
                delegated.cluster_node,
                delegated.database,
                delegated.space_id_override,
                delegated.storage,
                delegated.shared,
                delegated.models,
                delegated.deployment_plugins,
                delegated.deployment_flags,
                delegated.hosted_compute,
            ),
            None => {
                let policy = DeploymentPolicy::resolve(
                    proxy.deployment(),
                    false,
                    public_url.as_deref().and_then(authority_of).as_deref(),
                    workers.is_supervisor(),
                    containerized,
                    None,
                )?;
                #[cfg(any(test, feature = "test-support"))]
                let authority: Arc<dyn super::SessionAuthority> =
                    Arc::new(super::test_support::TestSessionAuthority);
                #[cfg(any(test, feature = "test-support"))]
                let directory: Arc<dyn super::SpaceDirectory> =
                    Arc::new(super::test_support::TestSpaceDirectory);
                #[cfg(not(any(test, feature = "test-support")))]
                let authority: Arc<dyn super::SessionAuthority> =
                    Arc::new(super::auth::UnavailableSessionAuthority);
                #[cfg(not(any(test, feature = "test-support")))]
                let directory: Arc<dyn super::SpaceDirectory> =
                    Arc::new(crate::seam::UnavailableSpaceDirectory);
                (
                    authority, directory, None, policy, None, None, None, None, None, None, None,
                    None, None,
                )
            }
        };
        let deployment_mode = proxy.deployment();
        // Cluster policy tests predate the PostgreSQL requirement. Keep an
        // explicit test-only SQLite hatch; production builds ignore it.
        #[cfg(any(test, feature = "test-support"))]
        let sqlite_cluster_for_test = allow_sqlite_cluster;
        #[cfg(not(any(test, feature = "test-support")))]
        let sqlite_cluster_for_test = false;
        #[cfg(not(feature = "postgres"))]
        if !sqlite_cluster_for_test && _database_override.is_none() {
            let needs_postgres = match &database_plan {
                Some(plan) => plan.is_postgres(),
                None => {
                    deployment_mode.requires_postgres()
                        || std::env::var("NEHA_DATABASE_URL")
                            .is_ok_and(|value| value.starts_with("postgres"))
                }
            };
            if needs_postgres {
                return Err(ServerError::Config(crate::config::ConfigError::Invalid(
                    "this build has no PostgreSQL backend; rebuild with the postgres feature"
                        .to_owned(),
                )));
            }
        }
        // One Space per home. Take the lock before anything under the home is
        // touched: a second server that replayed a stale projection would undo
        // changes the first one appends, and it must not clear the running
        // Space's scratch or rename its database while it is refused.
        let home_lock = Arc::new(HomeLock::acquire(&home)?);
        // The container backend is switched off or absent and this deployment
        // runs no process-local Hosted Computers: startup must not invent a
        // host Workspace for an existing Hosted Computer.
        let hosted =
            HostedBackend::resolve(deployment_mode, workers.supervisor(), workers.is_disabled());
        let local_hosted = hosted.is_local();
        home.prepare_after_lock(local_hosted)?;
        let session_cookie = authority.session_cookie_name(space_id.as_deref().unwrap_or("space"));
        let browser_host = public_url
            .as_deref()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| browser_host(home.root()));
        let config = Config::load_with_storage(&home, storage_override)?;
        validate_public_pages_origin(
            &config.public_pages,
            &policy,
            &browser_host,
            public_url.as_deref(),
        )
        .map_err(ServerError::Config)?;
        let space_config = std::sync::Arc::new(config.runtime(policy.clone()));
        let storage = config.storage.clone();
        // Workspace archiving is an explicit deployment switch. Turning it on
        // without the S3 store that holds the archive bytes, or without a
        // Worker Supervisor whose PVCs it can release, would silently do
        // nothing; refuse the start instead and let the Operator fix it.
        let archive_policy = Config::workspace_archive_policy().map_err(ServerError::Config)?;
        let event_retention_policy =
            Config::event_retention_policy().map_err(ServerError::Config)?;
        let archive_always_on = workers.supervisor().is_some_and(|config| config.always_on);
        validate_workspace_archive_start(archive_policy, &storage, workers.supervisor().is_some())
            .map_err(ServerError::Config)?;
        #[cfg(feature = "postgres")]
        let database = if let Some(database) = _database_override {
            database
        } else if sqlite_cluster_for_test {
            neha_record_sql::postgres::Database::Sqlite
        } else if let Some(plan) = database_plan.as_ref() {
            neha_record_sql::postgres::startup_database_from_plan(plan)
                .await
                .map_err(|error| ServerError::Postgres(error.to_string()))?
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
            Some(shared) => CatalogStore::with_cache_and_lazy_http(
                &config.catalog,
                catalog_cache,
                shared.catalog_http_slot(),
                policy.security.clone(),
            ),
            None => {
                CatalogStore::with_cache(&config.catalog, catalog_cache, policy.security.clone())
            }
        });
        crate::metrics::install_mcp_telemetry();
        let local_hosted = local_hosted.then(|| LocalSandboxRoot::from_home(&home));
        #[allow(unused_mut)]
        let mut sqlite_options = neha_record_sql::store::SqliteOpenOptions::durable();
        #[allow(unused_mut)]
        let mut secret_durability = crate::secrets::SecretDurability::Durable;
        #[cfg(any(test, feature = "test-support"))]
        if fast_sqlite_for_test {
            sqlite_options = neha_record_sql::store::SqliteOpenOptions::fast_for_test();
            secret_durability = crate::secrets::SecretDurability::Fast;
        }
        #[cfg(feature = "postgres")]
        let pg_pool = match &database {
            neha_record_sql::postgres::Database::Postgres(pools) => Some((*pools.business).clone()),
            neha_record_sql::postgres::Database::Sqlite => None,
        };
        #[cfg(feature = "postgres")]
        let postgres::OpenedSpace {
            store,
            record,
            identity,
            ownership,
            backend,
        } = match database {
            neha_record_sql::postgres::Database::Postgres(pools) => {
                let space_id = if let Some(space_id) = _space_id_override {
                    space_id
                } else {
                    crate::postgres::space_id_for_home(&home, space_id.as_deref())
                        .map_err(|error| ServerError::Postgres(error.to_string()))?
                };
                let record = Store::open_postgres_with_node(
                    (*pools.business).clone(),
                    (*pools.control).clone(),
                    space_id,
                    _cluster_node,
                )
                .await?;
                apply_workspace_archive_policy(&record, archive_policy, archive_always_on);
                #[cfg(feature = "test-support")]
                if postgres::FAIL_NEXT_OPEN
                    .lock()
                    .expect("activation failure injection")
                    .remove(&space_id)
                {
                    return Err(ServerError::Postgres(
                        "injected activation failure".to_owned(),
                    ));
                }
                let cluster_node = record.cluster_node();
                let lease = record
                    .space_lease()
                    .expect("a PostgreSQL Store holds its lease");
                let store = record.open_projected_with_clock(Arc::clone(&clock)).await?;
                let ownership: Arc<dyn neha_record::ownership::OwnershipGuard> =
                    Arc::new(lease.clone());
                let identity =
                    Identity::open_postgres_fenced((*pools.business).clone(), space_id, lease)
                        .await?;
                postgres::OpenedSpace {
                    store,
                    record,
                    identity,
                    ownership,
                    backend: Backend {
                        cluster_node,
                        pg_pool,
                    },
                }
            }
            neha_record_sql::postgres::Database::Sqlite => {
                let record =
                    Store::open_with_options(&home, space_id.as_deref(), sqlite_options).await?;
                apply_workspace_archive_policy(&record, archive_policy, archive_always_on);
                let store = record.open_projected_with_clock(Arc::clone(&clock)).await?;
                let identity =
                    Identity::open_with_durability(&home, sqlite_options.durability).await?;
                postgres::OpenedSpace {
                    store,
                    record,
                    identity,
                    ownership: home_lock.clone() as Arc<dyn neha_record::ownership::OwnershipGuard>,
                    backend: Backend {
                        cluster_node: None,
                        pg_pool,
                    },
                }
            }
        };
        #[cfg(not(feature = "postgres"))]
        let (store, record, identity, ownership, backend): (
            Arc<ProjectedStore>,
            Store,
            Identity,
            Arc<dyn neha_record::ownership::OwnershipGuard>,
            Backend,
        ) = {
            let record =
                Store::open_with_options(&home, space_id.as_deref(), sqlite_options).await?;
            apply_workspace_archive_policy(&record, archive_policy, archive_always_on);
            let store = record.open_projected_with_clock(Arc::clone(&clock)).await?;
            let identity = Identity::open_with_durability(&home, sqlite_options.durability).await?;
            (
                store,
                record,
                identity,
                home_lock.clone() as Arc<dyn neha_record::ownership::OwnershipGuard>,
                Backend::default(),
            )
        };
        let space_id = space_id.unwrap_or_else(|| store.space_scope().to_owned());
        let runtime = SharedRuntime::default();
        let bot_runtime = Arc::new(Mutex::new(
            neha_bot::runtime::RuntimeEphemeralState::with_clock_and_space(
                Arc::clone(&clock),
                space_id.clone(),
            ),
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
        let closed = Arc::new(AtomicBool::new(false));
        let (stopping, _) = broadcast::channel(1);
        let (channel_stopping, _) = broadcast::channel(4);
        let (outbound_flushed, _) = tokio::sync::watch::channel(true);
        let (push_flushed, _) = tokio::sync::watch::channel(true);
        let runs = Arc::new(RunQueue::with_clock(Arc::clone(&clock)));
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
        let blobs = Blobs::open(&home.blobs_dir(), &storage)?;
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
        replay_record(&home, &store, &runtime, &identity, hosted, Some(&space_id)).await?;
        // Connections created before following the Primary Bot was the default
        // stored the then-current Primary Bot. Clear those targets now that the
        // Record state knows who the Primary Bot is.
        {
            let record = store.record();
            let shared_state = store.shared_state();
            match crate::channel::service::clear_legacy_pinned_targets(&record, &shared_state).await
            {
                Ok(0) => {}
                Ok(cleared) => tracing::info!(
                    target: "neha::channel",
                    event = "channel.legacy_targets_cleared",
                    cleared,
                    "legacy auto-pinned channel targets now follow the Primary Bot"
                ),
                Err(error) => tracing::warn!(
                    target: "neha::channel",
                    event = "channel.legacy_targets_clear_failed",
                    error = %error,
                    "legacy auto-pinned channel targets could not be cleared"
                ),
            }
        }
        // A push service's contact must name the origin a phone can reach:
        // the external HTTPS origin when the Space serves one, not the
        // loopback origin only this machine can open.
        let relay_url = authority
            .push_relay_url(space_id.as_str())
            .await
            .ok()
            .flatten();
        let (secrets, push, model) = open_services(
            &home,
            &store,
            external_origin.as_deref().or(public_url.as_deref()),
            relay_url,
            shared.as_deref(),
            policy.security.clone(),
            deployment_mode,
            kek,
            secret_durability,
        )
        .await?;
        #[cfg(any(test, feature = "test-support"))]
        if allow_loopback_push {
            push.set_address_policy_for_test(crate::push::AddressPolicy::with_loopback());
        }
        let effective_flags =
            crate::seam::effective_flag_ruleset(deployment_flags.as_ref(), &space_config);
        let channel_weixin_enabled = effective_flags.is_enabled(
            neha::flags::FeatureFlag::ChannelWeixin,
            neha::flags::LabsOverride::default(),
        );
        let channel_telegram_enabled = effective_flags.is_enabled(
            neha::flags::FeatureFlag::ChannelTelegram,
            neha::flags::LabsOverride::default(),
        );
        let channels = crate::channel::Channels::open_with_kinds(
            store.record(),
            Arc::clone(&secrets),
            &policy.security,
            channel_weixin_enabled,
            channel_telegram_enabled,
        )
        .await;
        let (events, _) = broadcast::channel(256);
        let (revocations, _) = broadcast::channel(64);
        let initial_seq = store.last_seq().await?;
        let fanout = Arc::new(crate::fanout::FanoutRouter::with_last_seq(initial_seq));
        store.set_publisher(Arc::new(crate::fanout::ServerEventPublisher::new(
            events.clone(),
            store.shared_state(),
            Arc::clone(&fanout),
        )));
        // The Worker manager and the Compute meter share the settlement
        // cadence; capture it before the config moves into the runtime.
        let worker_config = workers.into_supervisor();
        let compute_settle = worker_config
            .as_ref()
            .map_or(crate::compute_meter::DEFAULT_SETTLE_INTERVAL, |config| {
                config.compute_settle()
            });
        let worker_runtime = match worker_config {
            Some(config) => {
                let runtime = match shared.as_ref() {
                    Some(shared) => crate::workers::WorkerRuntime::with_http_and_clock(
                        config,
                        shared.worker_http(),
                        Arc::clone(&clock),
                    ),
                    None => crate::workers::WorkerRuntime::with_clock(config, Arc::clone(&clock)),
                }
                .map_err(ServerError::Worker)?;
                runtime.set_epoch(ownership.fencing_token());
                Some(runtime)
            }
            None => None,
        };
        if let Some(runtime) = &worker_runtime {
            // The archive ledger outlives this process: load the mirror before
            // any client can see a restoring Computer or start a Run. A read
            // failure must not let an archived Computer be treated as active;
            // fail startup so the Pod retries instead of serving with an empty
            // (unknown) mirror.
            #[cfg(test)]
            if fail_archive_preload {
                return Err(ServerError::Store(
                    neha_record::store_error::StoreError::WriterGone,
                ));
            }
            let rows = store.archives().computer_workspace_archives().await?;
            runtime.replace_workspace_archive_rows(rows);
        }

        let state = store.shared_state();
        // Reseed pending FirstUseLocal claims on cold-wake startup so a second
        // lane cannot race a duplicate first-use card after passivation.
        let pending_approvals = store.reader().pending_approvals(None, false).await?;
        if let Ok(snapshot) = state.read() {
            runs.reseed_first_use_with(&snapshot, &pending_approvals);
        }
        let unsynced_deployment = Arc::new(neha_record::billing::UnsyncedDeploymentFlag::new());
        // Hosted Compute is billed only for worker-backed Computers. A Local
        // deployment is always free and must ignore the hosted rate setting.
        let compute_meter = worker_runtime.as_ref().map(|worker| {
            let fixed_policy = if deployment_mode == DeploymentMode::Local {
                neha::usage::ComputePolicy::free()
            } else {
                hosted_compute_fixed_policy()
            };
            crate::compute_meter::ComputeMeter::new_with_settle_interval_and_clock(
                store.record(),
                state.clone(),
                space_id.parse::<Id>().ok(),
                models.clone(),
                hosted_compute.clone(),
                fixed_policy,
                compute_settle,
                Arc::clone(&clock),
            )
            .with_subject_resolver(identity.subject_resolver())
            .with_unsynced_deployment(Arc::clone(&unsynced_deployment))
            .with_worker_runtime(Arc::downgrade(worker))
        });
        sweep_stale_export_tmp(&home);
        // The Worker manager and the meter observe each other through the
        // channel table: a drain change and a pending wake must reach clients
        // and viewers without the manager owning the server.
        let links = Arc::new(if worker_runtime.is_some() {
            ComputerLinks::with_hosted_workers_and_clock(Arc::clone(&clock))
        } else {
            ComputerLinks::with_clock(Arc::clone(&clock))
        });
        links.set_worker_space_url(worker_space_url);
        if let Some(runtime) = &worker_runtime {
            runtime.set_link_table(Arc::downgrade(&links));
        }
        // One pool serves every SSH Computer this process reaches. The
        // deployment's outbound policy decides which addresses it may dial.
        let ssh =
            neha_ssh::SshPool::new(secrets.clone(), neha_ssh::SshEgress::of(&policy.security));
        // The update distributor reads its sources from the environment and
        // refuses a malformed key or upstream here rather than at the first
        // download.
        let computer_updates = crate::computer_updates::ComputerUpdates::open(
            crate::computer_updates::ComputerUpdatesConfig::from_env(policy.security.clone())?,
            home.root(),
            Arc::clone(&secrets),
            store.record(),
            env!("NEHA_TARGET_TRIPLE"),
        )?;
        let server = Self {
            _home_lock: home_lock,
            ownership,
            record,
            backend,
            plane: Arc::new(crate::commands::plane::CommandPlane {
                config: space_config.clone(),
                model: Arc::clone(&model),
                file_quota: Arc::new(crate::commands::FileQuota::new(
                    space_config.limits.max_space_file_bytes,
                )),
                local_hosted,
                store: store.clone(),
                closed: Arc::clone(&closed),
                identity,
                blobs: Arc::new(blobs),
                state: state.clone(),
                runtime: Arc::clone(&runtime),
                bot_runtime: Arc::clone(&bot_runtime),
                local_process_managers,
                secrets: Arc::clone(&secrets),
                channels: Some(Arc::clone(&channels)),
                assist: crate::assist_llm::Assist::new(Arc::clone(&model)),
                suggestions: crate::commands::suggestions::SuggestionCache::new(),
                digests: crate::commands::attention::DigestCache::new(),
                next_prompt: crate::commands::next_prompt::NextPromptCache::new(),
                catalog,
                events,
                deferred_wake_changes: tokio::sync::broadcast::channel(128).0,
                fanout: Arc::clone(&fanout),
                links,
                ssh,
                screens: Arc::new(crate::screens::Screens::with_state_and_clock(
                    state,
                    Arc::clone(&clock),
                )),
                presence: {
                    let presence = crate::presence::Presence::with_clock(Arc::clone(&clock));
                    presence.anchor_digest_baseline(initial_seq);
                    presence
                },
                pairings: tokio::sync::Mutex::new(PairingAttempts::default()),
                locks: Arc::new(crate::commands::Locks::default()),
                deployment: deployment_mode,
                worker_runtime,
                hosted_compute,
                compute_meter: compute_meter.clone(),
                mcp_tools: crate::commands::McpToolsCache::default(),
                runs,
                temp_chat: Arc::new(crate::commands::bot_temp_chat_link::TempChatGuard::default()),
                expiry: neha_bot::expiry::Expiry::with_clock(
                    clock,
                    space_config.limits.unattended_expiry,
                ),
                automation: std::sync::Arc::new(
                    neha_bot::automation::AutomationControl::with_ceilings(
                        space_config.limits,
                        space_config.ceilings,
                    ),
                ),
                package_indexes: crate::package_index::PackageIndexCache::default(),
                signins: tokio::sync::Mutex::new(HashMap::new()),
                oauth: match shared.as_ref() {
                    Some(shared) => crate::oauth::OAuthClient::with_lazy_http(
                        shared.oauth_http_slot(),
                        policy.security.clone(),
                    ),
                    None => crate::oauth::OAuthClient::with_policy(policy.security.clone()),
                },
                authority,
                directory,
                space_id: space_id.clone(),
                models,
                deployment_plugins,
                deployment_flags,
                quota_reservations: Arc::new(neha_record::billing::QuotaReservations::default()),
                unsynced_deployment,
                voice: Arc::new(crate::commands::plane::VoiceSessions::default()),
                browser_host,
                public_url,
                external_origin: external_origin.clone(),
                computer_updates: Some(Arc::clone(&computer_updates)),
            }),
            run_wake: std::sync::OnceLock::new(),
            run_deps: std::sync::OnceLock::new(),
            home,
            storage,
            model,
            revocations,
            stopping,
            channel_stopping,
            outbound_flushed,
            push_flushed,
            tool_timeout,
            #[cfg(any(test, feature = "test-support"))]
            native_responses_started: std::sync::atomic::AtomicUsize::new(0),
            event_retention_policy,
            pairs: Mutex::new(PairLimiter::default()),
            pair_polls: Mutex::new(PairLimiter::default()),
            pair_work: tokio::sync::Semaphore::new(ANONYMOUS_PAIR_PERMITS),
            pair_tokens: PairTokens::default(),
            pair_redeem: tokio::sync::Mutex::new(()),
            ssh_upgrades: SshUpgrades::default(),
            catchup_work: tokio::sync::Semaphore::new(super::CATCHUP_RECOVERY_PERMITS),
            session_liveness: super::delegated::SessionLivenessCache::default(),
            start_ticket: Mutex::new(None),
            closed,
            ws_clients: AtomicU64::new(0),
            temp_chat_turns: Arc::new(tokio::sync::Semaphore::new(
                public_chat::TEMP_CHAT_MAX_CONCURRENT_TURNS,
            )),
            idle_since: Mutex::new(None),
            live_sockets: AtomicU64::new(0),
            workers_running: AtomicU64::new(0),
            uploads: Mutex::new(std::collections::HashMap::new()),
            voice_locks: Mutex::new(std::collections::HashMap::new()),
            bot_transcribe_permits: Mutex::new(std::collections::HashMap::new()),
            speech_locks: Mutex::new(std::collections::HashMap::new()),
            voice_session_locks: Mutex::new(std::collections::HashMap::new()),
            thumb_locks: Mutex::new(std::collections::HashMap::new()),
            thumb_passthrough: Mutex::new(super::thumbnails::ThumbPassthroughCache::default()),
            thumb_work: Arc::new(tokio::sync::Semaphore::new(
                super::thumbnails::THUMB_WORK_PERMITS,
            )),
            ui,
            protected_ui_paths,
            client_release_cache: tokio::sync::Mutex::new(
                super::client::ClientReleaseCache::default(),
            ),
            session_cookie,
            external_origin,
            browser_authority: Mutex::new(None),
            proxy: proxy.with_exempt_paths(WORKER_PROXY_EXEMPT_PATHS),
            push,
            channels,
            page_previews: Arc::new(crate::page_preview::PagePreviews::new()),
            provisioning: tokio::sync::Mutex::new(()),
            export_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            computer_updates,
            metrics_token: std::sync::RwLock::new(
                metrics_token.unwrap_or_else(crate::metrics::token),
            ),
        };
        server
            .plane
            .automation
            .install_host(crate::commands::bot_ports::weak_plane_host(&server.plane));
        if shared.is_some() {
            server
                .links
                .set_public_host(Some(server.browser_host.clone()));
        } else if let Ok(host) = std::env::var("NEHA_BOT_HOST")
            && !host.trim().is_empty()
        {
            server.links.set_public_host(Some(host.trim().to_owned()));
        }
        // Background sessions survive this process. Hydrate their launch
        // rules and read windows from the record now, before any Run can
        // create an in-process manager, and hand the session registry the
        // authority its event consumer needs.
        server.plane.process_sessions().install_event_scope(
            neha_bot::process_events::EventScope::from_deps(&server.run_deps()),
        );
        neha_bot::process_events::startup_reconcile(&server.plane.plane_holder()).await?;
        // Re-check bound Board Tasks after reconciling stale in-process Hosted
        // background processes so no Task stays Claimed behind a dead sandbox.
        settle_board_tasks(&server.store).await?;
        Ok(server)
    }

    /// Returns the lock that serializes uploads in one Chat.
    ///
    /// Two uploads of the same bytes must not both record a File; a Bot's run
    /// holds its own lock and never waits on this one.
    pub(super) fn upload_lock(&self, chat: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.uploads.lock().expect("upload lock");
        if let Some(lock) = locks.get(&chat).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(chat, Arc::downgrade(&lock));
        lock
    }

    /// Returns the lock that serializes speech-to-text calls for one Account.
    ///
    /// An Account has at most one transcription in flight; a second call
    /// while one runs is refused `429` instead of queueing behind it.
    pub(super) fn voice_lock(&self, account: Id) -> Arc<tokio::sync::Mutex<()>> {
        Self::account_lock(&self.voice_locks, account)
    }

    /// Returns a per-Account semaphore bounding concurrent Bot audio
    /// transcriptions (4 in flight) so parallel Subagents can transcribe
    /// without blocking User dictation or exhausting Space memory.
    pub(super) fn bot_transcribe_permits(&self, account: Id) -> Arc<tokio::sync::Semaphore> {
        let mut locks = self
            .bot_transcribe_permits
            .lock()
            .expect("bot transcribe semaphore map");
        if let Some(sem) = locks.get(&account).and_then(std::sync::Weak::upgrade) {
            return sem;
        }
        locks.retain(|_, sem| sem.strong_count() > 0);
        let sem = Arc::new(tokio::sync::Semaphore::new(4));
        locks.insert(account, Arc::downgrade(&sem));
        sem
    }

    /// Returns the lock that serializes read-aloud requests for one Account.
    ///
    /// An Account has at most one speech request in flight — from the body to
    /// the Provider's first byte; the audio stream itself holds no lock — and
    /// a second call meanwhile is refused `429` instead of queueing behind it.
    /// The lock is separate from [`Self::voice_lock`], so dictating while a
    /// reply is being read aloud is never refused.
    pub(super) fn speech_lock(&self, account: Id) -> Arc<tokio::sync::Mutex<()>> {
        Self::account_lock(&self.speech_locks, account)
    }

    /// Returns the lock that admits one voice conversation per Account per
    /// Chat.
    ///
    /// The socket holds it for as long as it stays open; a second connection
    /// to the same Chat is refused `429` instead of joining it.
    pub(super) fn voice_session_lock(&self, account: Id, chat: Id) -> Arc<tokio::sync::Mutex<()>> {
        Self::account_lock(&self.voice_session_locks, (account, chat))
    }

    /// Returns the singleflight lock for one `(sha256, tier)` thumbnail build,
    /// dropping entries whose last waiter has finished.
    pub(super) fn thumb_lock(
        &self,
        sha256: &str,
        tier: super::thumbnails::ThumbTier,
    ) -> Arc<tokio::sync::Mutex<()>> {
        let key = (sha256.to_owned(), tier);
        let mut locks = self.thumb_locks.lock().expect("thumbnail lock");
        if let Some(lock) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    /// Returns whether `(sha256, tier)` is known to pass through as the
    /// original bytes without re-encoding.
    pub(super) fn is_thumb_passthrough(
        &self,
        sha256: &str,
        tier: super::thumbnails::ThumbTier,
    ) -> bool {
        self.thumb_passthrough
            .lock()
            .expect("thumbnail passthrough cache")
            .contains(sha256, tier)
    }

    /// Records that `(sha256, tier)` passed through as original bytes so
    /// subsequent requests stream directly without re-decoding.
    pub(super) fn remember_thumb_passthrough(
        &self,
        sha256: &str,
        tier: super::thumbnails::ThumbTier,
    ) {
        self.thumb_passthrough
            .lock()
            .expect("thumbnail passthrough cache")
            .insert(sha256, tier);
    }

    /// Returns the lock one voice route serializes on for `key` — an Account,
    /// or an Account and a Chat — dropping entries whose last holder has gone.
    fn account_lock<K: std::hash::Hash + PartialEq + Eq + Copy>(
        locks: &Mutex<super::WeakLocks<K>>,
        key: K,
    ) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = locks.lock().expect("voice lock");
        if let Some(lock) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    /// Returns whether the Space has stopped accepting work.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Starts the Pod drain: the Space keeps serving, but its Runs stop at
    /// their next safe point.
    ///
    /// This is intentionally separate from [`Self::close`]: a drain must not
    /// set `closed`, stop the Run pumps, or tell accepted sockets to end. The
    /// current Model attempt or Action finishes, no retry or next Step starts,
    /// and every Run stays `Running` in the record for the new owner to
    /// resume. The marker is never cleared, so it remains readable while the
    /// Space unloads.
    pub(crate) fn begin_pod_drain(&self) {
        self.runs.begin_drain();
    }

    /// Returns whether this Pod began draining the Space.
    pub(crate) fn pod_draining(&self) -> bool {
        self.runs.draining()
    }

    /// Returns the Hosted Compute meter, when this Space bills worker run time.
    pub(crate) fn compute_meter(&self) -> Option<&Arc<crate::compute_meter::ComputeMeter>> {
        self.plane.compute_meter.as_ref()
    }

    /// Subscribes to the synchronous fatal/normal-close signal.
    pub(crate) fn subscribe_stopping(&self) -> broadcast::Receiver<()> {
        self.stopping.subscribe()
    }

    /// Subscribes to the outbound loops' flush-and-stop signal.
    pub(crate) fn subscribe_channel_stopping(&self) -> broadcast::Receiver<()> {
        self.channel_stopping.subscribe()
    }

    /// Asks the outbound loops to flush their buffered work and stop.
    pub(crate) fn stop_channel_outbound(&self) {
        let _ = self.channel_stopping.send(());
    }

    /// Marks the outbound loop as holding buffered work at task start.
    pub(crate) fn begin_outbound_flush(&self) {
        self.outbound_flushed.send_replace(false);
    }

    /// Marks the outbound loop as drained, releasing any graceful stop waiter.
    pub(crate) fn mark_outbound_flushed(&self) {
        self.outbound_flushed.send_replace(true);
    }

    /// Marks the Web Push follower as holding buffered work at task start.
    pub(crate) fn begin_push_flush(&self) {
        self.push_flushed.send_replace(false);
    }

    /// Marks the Web Push follower as drained, releasing any graceful stop
    /// waiter.
    pub(crate) fn mark_push_flushed(&self) {
        self.push_flushed.send_replace(true);
    }

    /// Waits for the channel outbound loop and Web Push follower to flush,
    /// bounded so stop never hangs.
    pub(crate) async fn wait_for_outbound_flush(&self, timeout: Duration) {
        if *self.outbound_flushed.borrow() && *self.push_flushed.borrow() {
            return;
        }
        let wait_outbound = wait_for_flush_flag(&self.outbound_flushed, timeout);
        let wait_push = wait_for_flush_flag(&self.push_flushed, timeout);
        tokio::join!(wait_outbound, wait_push);
    }

    /// Marks the Pod draining before shutdown releases any Space.
    ///
    /// Compute billing is intentionally flushed later by `stop_and_flush_billing`
    /// once active runs, background tasks, and accepted sockets have drained, so
    /// time elapsed during the drain window stays billed.
    pub(crate) async fn begin_drain(&self) {
        if let Err(error) = self.backend.drain().await {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_failed",
                error = %error,
                "the Pod could not persist its draining marker"
            );
        }
    }

    /// Returns whether all passivity conditions held for the idle window.
    pub(crate) fn passivation_due(&self, idle_window: Duration) -> bool {
        let now = self.expiry.clock().now();
        let busy_runs = self
            .store
            .has_passivation_blocking_runs(now)
            .unwrap_or(true);
        let worker_transfer_busy = {
            #[cfg(any(test, feature = "postgres"))]
            {
                self.worker_runtime
                    .as_ref()
                    .is_some_and(|workers| workers.workspace_transfer_blocks_passivation())
            }
            #[cfg(not(any(test, feature = "postgres")))]
            {
                false
            }
        };
        let busy = self.ws_clients.load(Ordering::SeqCst) > 0
            || self.live_sockets.load(Ordering::SeqCst) > 0
            || self.temp_chat_turns.available_permits()
                < public_chat::TEMP_CHAT_MAX_CONCURRENT_TURNS
            || busy_runs
            || self.workers_running.load(Ordering::SeqCst) > 0
            || self.links.connected() > 0
            || worker_transfer_busy;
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
        let lost = self.ownership.assert_live().is_err() || self.backend.is_fenced();
        if !lost {
            return false;
        }
        self.close();
        self.runs.shutdown().await;
        true
    }

    /// Schedules the Ready Tasks start-up left waiting, once the Run queue
    /// runs.
    ///
    /// Start-up reconciliation settles bound Tasks but schedules nothing, and
    /// the passes that were due when the Space stopped are gone.
    pub(crate) async fn schedule_ready_tasks(&self) {
        crate::commands::command_root(async {
            match crate::commands::schedule_ready_containers(
                &self.store,
                &self.state,
                self.locks.groups(),
                &self.runs,
                self.effective_max_concurrent_runs_per_bot(),
            )
            .await
            {
                Ok(queued) => {
                    for bot in queued {
                        self.runs.enqueue_deps(&self.run_deps(), bot);
                    }
                }
                Err(error) => tracing::warn!(
                    target: "neha::runs",
                    event = "board.schedule.fail",
                    error = %error,
                    "the Board scheduler could not claim the Tasks start-up left ready"
                ),
            }
        })
        .await;
    }

    /// Starts due background work after a cold Space is activated.
    pub(crate) fn wake(&self) {
        self.runs.wake_all_deps(&self.run_deps());
    }

    /// Reaps the background processes of a Worker that is going away.
    ///
    /// A drain or a Compute refusal stops the machine the processes run on, so
    /// their rows cannot be resumed by any reconnect. This Tier 3 entry keeps
    /// the Worker manager from depending on `neha-bot`; both call sites in the
    /// manager and the channel handshake use it.
    pub(crate) async fn reap_drained_background(&self, computer: Id, reason: &str) {
        let deps = self.run_deps();
        neha_bot::process_events::reap_computer(&deps, computer, reason).await;
    }

    /// Returns the narrow capabilities a Run pump owns.
    pub(crate) fn run_deps(&self) -> RunDeps {
        self.run_deps
            .get_or_init(|| {
                let home_lock: Arc<dyn std::any::Any + Send + Sync> = self._home_lock.clone();
                crate::commands::bot_ports::run_deps(
                    &self.plane,
                    Arc::clone(&self.model),
                    home_lock,
                    self.tool_timeout,
                )
            })
            .clone()
    }

    /// Opens a SQLite test Space whose File store is the given storage.
    ///
    /// Tests that exercise Workspace archives point the File store at a fake
    /// S3 endpoint and pass the same storage to this constructor.
    #[cfg(test)]
    pub(crate) async fn open_with_storage_for_test(
        home: Home,
        storage: Storage,
        workers: crate::config::WorkerPlan,
    ) -> Result<Self, ServerError> {
        Self::open_delegated(Self::storage_options_for_test(home, storage, workers)?).await
    }

    #[cfg(test)]
    fn storage_options_for_test(
        home: Home,
        storage: Storage,
        workers: WorkerPlan,
    ) -> Result<SpaceOptions, ServerError> {
        let proxy = ProxyConfig::local_for_test();
        let policy = crate::config::DeploymentPolicy::resolve(
            crate::config::DeploymentMode::Local,
            false,
            None,
            false,
            false,
            None,
        )
        .map_err(ServerError::Config)?;
        let mut options = SpaceOptions::new(home, workers, proxy);
        options.delegated = Some(DelegatedSpaceOptions {
            authority: Arc::new(super::test_support::TestSessionAuthority),
            directory: Arc::new(super::test_support::TestSpaceDirectory),
            space_id: None,
            policy,
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: Some(storage),
            shared: None,
            models: None,
            deployment_plugins: None,
            deployment_flags: None,
            hosted_compute: None,
        });
        Ok(options)
    }

    /// Recovers Runs interrupted before this start.
    pub(crate) async fn recover_interrupted_runs(
        &self,
    ) -> Result<(), neha_record_sql::store::StoreError> {
        recover_interrupted(&self.plane).await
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
        // An upgrade job holds a server handle while it waits on SSH; abort it
        // so the Space can release its home lock instead of waiting out a
        // remote command's timeout.
        self.ssh_upgrades
            .abort_all(self.plane.clock().monotonic_now());
        self.computer_updates.close();
        self.runs.stop();
        self.fanout.clear();
        self.session_liveness.clear();
        self.presence.clear();
        let _ = self.stopping.send(());
        self.stop_channel_outbound();
    }

    /// Returns the router a listener serves.
    pub fn router(self: &Arc<Self>) -> Router {
        let mut router = Router::new()
            .route("/healthz", get(health))
            .route("/readyz", get(ready))
            .route("/internal/spaces/{id}/wake", post(wake_space))
            .route("/metrics", any(metrics))
            .route(ep::ME, get(me))
            .route(
                ep::ME_LOCALE,
                axum::routing::put(crate::server::channel_api::set_my_locale),
            )
            .route(ep::DIAGNOSTICS, get(diagnostics))
            .route(ep::LOGOUT, post(logout))
            .route(ep::PUSH, get(push_status))
            .route(ep::CHANNELS, get(crate::server::channel_api::list))
            .route(
                ep::CHANNELS_WEIXIN_AUTH_START,
                post(crate::server::channel_api::auth_start),
            )
            .route(
                ep::CHANNELS_WEIXIN_AUTH_BY_AUTH,
                get(crate::server::channel_api::auth_poll),
            )
            .route(
                ep::CHANNELS_TELEGRAM_AUTH_START,
                post(crate::server::channel_api::telegram_auth_start),
            )
            .route(
                ep::CHANNELS_TELEGRAM_AUTH_BY_AUTH,
                get(crate::server::channel_api::telegram_auth_poll),
            )
            .route(
                ep::CHANNELS_BY_KIND,
                patch(crate::server::channel_api::patch)
                    .delete(crate::server::channel_api::disconnect),
            )
            .route(
                ep::PUSH_SUBSCRIPTIONS,
                post(push_subscribe).delete(push_unsubscribe),
            )
            .route(ep::SHELL, get(shell_recovery))
            .route(ep::SOCKET, get(socket))
            .route(ep::COMPUTER_SOCKET, get(computer_socket))
            .route(ep::COMPUTER_SCREEN, get(computer_screen))
            .route(ep::SCREENS_BY_BOT, get(screen))
            .route(ep::COMPUTER_TICKET, post(computer_ticket))
            .route(ep::COMPUTER_PAIR, post(computer_pair))
            .route(ep::COMPUTERS_PAIR, post(computer_pair_start))
            .route(ep::COMPUTERS_PAIR_BY_DEVICE, post(computer_pair_poll))
            .route(ep::COMPUTERS_PAIR_TOKEN, post(computer_pair_token_create))
            .route(ep::COMPUTER_PAIR_TOKEN, post(computer_pair_token_redeem))
            .route(
                ep::COMPUTERS_BY_COMPUTER_SSH_UPGRADE,
                post(computer_ssh_upgrade),
            )
            .route(
                ep::COMPUTERS_BY_COMPUTER_SSH_UPGRADE_BY_JOB,
                get(computer_ssh_upgrade_status),
            )
            .route(ep::COMPUTER_UPDATE_MANIFEST, get(computer_update_manifest))
            .route(
                ep::COMPUTER_UPDATE_ARTIFACT_BY_TARGET_BY_KIND,
                get(computer_update_artifact),
            )
            .route(
                ep::COMPUTER_UPDATE_DESKTOP_BY_FILENAME,
                get(computer_update_desktop),
            )
            .route(
                ep::CHATS_BY_CHAT_FILES,
                post(file_upload).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize)),
            )
            .route(ep::CHATS_BY_CHAT_EXPORT, get(super::export::export_chat))
            .route(ep::FILES_BY_ID, get(file_download))
            .route(ep::FILES_BY_ID_PREVIEW, get(file_preview))
            .route(
                ep::BOT_TEMPLATE_FILES,
                post(upload_bot_template).layer(DefaultBodyLimit::max(MAX_BOT_TEMPLATE_BYTES)),
            )
            .route(ep::BOT_TEMPLATE_FILES_BY_DIGEST, get(download_bot_template))
            .route(ep::VOICE_CONFIG, get(crate::server::voice::config))
            .route(
                ep::VOICE_DICTATE,
                get(crate::server::voice_dictate::dictate),
            )
            .route(
                ep::VOICE_SESSION,
                get(crate::server::voice_session::session),
            )
            .route(
                ep::VOICE_SPEECH,
                post(crate::server::voice::speech).layer(DefaultBodyLimit::max(
                    crate::server::voice::MAX_VOICE_SPEECH_BYTES,
                )),
            )
            .route(
                ep::VOICE_TRANSCRIBE,
                post(crate::server::voice::transcribe).layer(DefaultBodyLimit::max(
                    crate::server::voice::MAX_VOICE_AUDIO_BYTES,
                )),
            )
            .route(
                ep::RUNS_BY_RUN_ACTIONS_BY_ACTION_IMAGE,
                get(run_action_image),
            )
            .route(
                ep::RUNS_BY_RUN_WINDOW_PREVIEWS_BY_PREVIEW,
                get(super::files::run_window_preview),
            )
            .route(ep::BOT_MESSAGES, post(bot_message))
            .route(
                ep::BOT_AUDIO_TRANSCRIBE,
                post(crate::server::voice::bot_transcribe).layer(DefaultBodyLimit::max(
                    crate::server::voice::MAX_VOICE_AUDIO_BYTES,
                )),
            )
            .route(ep::BOT_LIBRARY, get(bot_library))
            .route(ep::BOT_EXPORT, get(super::export::bot_export_chat))
            .route(ep::BOT_BOARD, get(bot_board_read))
            .route(ep::BOT_TASKS, get(bot_task_list))
            .route(ep::BOT_TASKS_BY_TASK, get(bot_task_get))
            .route(ep::BOT_THREADS, get(bot_thread_list))
            .route(ep::BOT_THREADS_BY_THREAD, get(bot_thread_read))
            .route(
                ep::BOT_FILES,
                post(bot_file_upload).layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize)),
            )
            .route(ep::BOT_FILES_BY_ID, get(bot_file_download))
            .route(
                ep::BOT_PAGES,
                post(bot_page_create).layer(DefaultBodyLimit::max(MAX_PAGE_BYTES as usize)),
            )
            .route(
                ep::BOT_PAGES_BY_PAGE,
                get(bot_page_download)
                    .post(bot_page_save)
                    .layer(DefaultBodyLimit::max(MAX_PAGE_BYTES as usize)),
            )
            .route(ep::PAGES_BY_PAGE_CONTENT, get(page_content))
            .route(ep::PAGES_BY_PAGE_PRINT, get(page_print))
            .route(ep::PAGES_BY_PAGE_DOWNLOAD, get(page_download))
            .route("/p/{token}", get(public_pages::public_page))
            .route(
                "/p/{space_id}/{token}",
                get(public_pages::public_page_scoped),
            )
            .route("/t/{token}", get(public_templates::public_template))
            .route(
                "/t/{space_id}/{token}",
                get(public_templates::public_template_scoped),
            )
            .route(
                "/t/{token}/download",
                get(public_templates::public_template_download),
            )
            .route(
                "/t/{space_id}/{token}/download",
                get(public_templates::public_template_download_scoped),
            )
            .route("/c/{token}", get(public_chat::temp_chat_page))
            .route(
                "/c/{space_id}/{token}",
                get(public_chat::temp_chat_page_scoped),
            )
            .route(
                "/c/{token}/messages",
                post(public_chat::temp_chat_messages)
                    .layer(DefaultBodyLimit::max(public_chat::MAX_TEMP_CHAT_BODY_BYTES)),
            )
            .route(
                "/c/{space_id}/{token}/messages",
                post(public_chat::temp_chat_messages_scoped)
                    .layer(DefaultBodyLimit::max(public_chat::MAX_TEMP_CHAT_BODY_BYTES)),
            )
            .route(ep::PAGE_PREVIEWS_PENDING, get(crate::page_preview::pending))
            .route(
                ep::PAGE_PREVIEWS_BY_PAGE,
                post(crate::page_preview::upload).layer(DefaultBodyLimit::max(
                    crate::page_preview::MAX_PREVIEW_BYTES,
                )),
            )
            .route(ep::MCP_SIGNIN_BIND, get(mcp_sign_in_bind))
            .route(ep::MCP_SIGNIN_BY_KEY_CALLBACK, get(mcp_sign_in_callback))
            .route(
                "/.well-known/neha-oauth-client/{document}",
                get(oauth_client_metadata),
            )
            .route(ep::MCP_CARD_SANDBOX, get(mcp_card_sandbox))
            .route(ep::WIDGETS_SANDBOX, get(widget_sandbox))
            .route(ep::WIDGETS_ASSETS_BY_NAME, get(widget_asset))
            .route(ep::WIDGETS_BY_FILE_ID_CONTENT, get(widget_content))
            .route(ep::WIDGETS_BY_MESSAGE_ID_PROMOTE, post(widget_promote))
            // The external Webhook ingress sits outside `/api` on purpose:
            // its caller is another server authenticating with its own
            // credential, so the guard skips the browser Origin rule for it.
            .route("/hooks/v1", any(crate::server::webhook::missing))
            .route("/hooks/v1/", any(crate::server::webhook::missing))
            .route("/hooks/v1/{*rest}", any(crate::server::webhook::trigger))
            .route("/api", any(api_not_found))
            .route("/api/", any(api_not_found))
            .route("/api/{*rest}", any(api_not_found));
        {
            use super::directory;
            router = router
                .route(ep::SPACE_BOOTSTRAP, get(space_bootstrap))
                .route(ep::SPACE_ATTENTION, get(super::attention::get))
                .route(ep::SPACE_NAME, patch(directory::rename_space))
                .route(ep::SPACE_MEMBERS, get(directory::members))
                .route(
                    ep::SPACE_MEMBERS_BY_LOCAL_USER_ID_REMOVE_IMPACT,
                    get(directory::remove_impact).post(directory::remove_impact),
                )
                .route(
                    ep::SPACE_MEMBERS_BY_LOCAL_USER_ID_REMOVE,
                    post(directory::remove_member),
                )
                .route(
                    ep::SPACE_LEAVE_IMPACT,
                    get(directory::leave_impact).post(directory::leave_impact),
                )
                .route(ep::SPACE_LEAVE, post(directory::leave_space))
                .route(
                    ep::SPACE_INVITATIONS,
                    get(directory::invitations).post(directory::create_invitation),
                )
                .route(
                    ep::SPACE_INVITATIONS_RECEIVED_COUNT,
                    get(directory::received_invitation_count),
                )
                .route(
                    ep::SPACE_INVITATIONS_BY_INVITATION_ID,
                    get(directory::invitation_status),
                )
                .route(
                    ep::SPACE_INVITATIONS_BY_INVITATION_ID_URL,
                    get(directory::invitation_url),
                )
                .route(
                    ep::SPACE_INVITATIONS_BY_INVITATION_ID_REVOKE,
                    post(directory::revoke_invitation),
                )
                .route(ep::SPACE_EXPORT, get(super::export::export_space));
        }
        if !self.single_origin() {
            router = router
                .route("/__auth", get(super::delegated::host_auth))
                .route(ep::LOGOUT_SPACE, post(logout_space))
                .fallback(get(super::delegated::space_page));
        } else if self.ui.is_some() {
            router = router.fallback(get(client_file));
        }
        let router = router
            .route_layer(middleware::from_fn(matched_route))
            .layer(DefaultBodyLimit::max(64 * 1024))
            .layer(middleware::from_fn_with_state(
                Arc::clone(self),
                internal_gateway_guard,
            ))
            .layer(middleware::from_fn_with_state(Arc::clone(self), guard))
            .layer(middleware::from_fn(trace_request));
        // The lock-order root is a debug and test aid; `lock_order_root` is
        // compiled out with this same cfg, so installing it in a release build
        // would not resolve. The request path stays direct in release.
        #[cfg(any(debug_assertions, test, feature = "test-support"))]
        let router = router.layer(middleware::from_fn(lock_order_root));
        router.with_state(Arc::clone(self))
    }
}

/// How long a caller waits before it polls an update that is still being
/// prepared.
const UPDATE_RETRY_AFTER: &str = "3";

/// Counts one update request against its source address and authenticates
/// it.
///
/// A Computer Bearer token follows the channel handshake's checks — the
/// token resolves to a recorded Computer whose owner is still a Member — and
/// never needs a Cookie; a Hosted Worker's token is refused because the
/// Supervisor alone replaces its container. A Session cookie follows the
/// browser Origin rules the guard already applied and must belong to a
/// Member who owns at least one Local Computer.
async fn admit_update_request(
    server: &Arc<SpaceServer>,
    peer: SocketAddr,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let source = server.proxy.client_ip(peer.ip(), method, uri, headers);
    if !server.computer_updates.allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many update requests; wait a minute",
        ));
    }
    let unauthorized = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "a Computer token or a Space Session is required",
        )
    };
    if let Some(token) = bearer(headers) {
        if let Some(computer) = server
            .identity
            .authenticate_computer(token)
            .await
            .map_err(identity_error)?
        {
            let recorded = {
                let state = server
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("the Space state is locked"))?;
                state
                    .computers
                    .get(&computer)
                    .map(|view| (view.owner, view.kind.clone()))
            };
            let Some((owner, kind)) = recorded else {
                return Err(unauthorized());
            };
            if kind != "local" {
                return Err(ApiError::forbidden("only Local Computers download updates"));
            }
            if !server.delegated_member_active(owner).await? {
                return Err(unauthorized());
            }
            return Ok(());
        }
        // A Bearer that is no Computer token may still be a Session token.
        if let Some(authenticated) = server.authenticate_token(token).await? {
            return require_local_computer_owner(server, authenticated.account.id).await;
        }
        return Err(unauthorized());
    }
    let account = browser_session(server, headers)
        .await
        .ok_or_else(unauthorized)?;
    require_local_computer_owner(server, account.id).await
}

async fn require_local_computer_owner(
    server: &Arc<SpaceServer>,
    account: Id,
) -> Result<(), ApiError> {
    let owns_local = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("the Space state is locked"))?;
        state
            .computers
            .values()
            .any(|computer| computer.owner == account && computer.kind == "local")
    };
    if owns_local {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "update downloads need a Local Computer",
        ))
    }
}

/// Serves `GET /api/computer/update/manifest`.
async fn computer_update_manifest(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    if let Err(error) = admit_update_request(&server, peer, &method, &uri, &headers).await {
        return error.into_response();
    }
    match server.computer_updates.manifest_response().await {
        Ok(envelope) => Json(envelope).into_response(),
        Err(UpdateError::Preparing) => update_pending(),
        Err(error) => update_refusal(error).into_response(),
    }
}

/// Serves `GET /api/computer/update/artifact/{target}/{kind}`.
///
/// A cached artifact streams its verified bytes with `200`; a missing one
/// starts the single background fill and answers `202` with `Retry-After`,
/// never a synchronous download and never an unverified byte.
async fn computer_update_artifact(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    AxumPath((target, kind)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(error) = admit_update_request(&server, peer, &method, &uri, &headers).await {
        return error.into_response();
    }
    match server.computer_updates.artifact(&target, &kind).await {
        Ok(ArtifactOutcome::Ready(stored)) => {
            serve_cached_artifact(&server.computer_updates, stored, &headers).await
        }
        Ok(ArtifactOutcome::Pending) | Err(UpdateError::Preparing) => update_pending(),
        Err(error) => update_refusal(error).into_response(),
    }
}

/// Serves `GET /api/computer/update/desktop/{filename}`.
///
/// The `electron-updater` feed authenticates with the short-lived ticket the
/// Space issued for one Desktop update, carried as `Authorization: Bearer`.
/// Electron never holds a Computer token, so no other credential is looked
/// at here.
async fn computer_update_desktop(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    AxumPath(filename): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let source = server.proxy.client_ip(peer.ip(), &method, &uri, &headers);
    if !server.computer_updates.allows(source) {
        return ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many update requests; wait a minute",
        )
        .into_response();
    }
    let refused = |message: &'static str| {
        tracing::warn!(
            target: "neha::security",
            event = "security.reject",
            reason = "update_ticket",
            "a Desktop update feed request carried no valid ticket"
        );
        ApiError::new(StatusCode::UNAUTHORIZED, ErrorCode::Unauthorized, message)
    };
    let Some(ticket) = ticket_from_request(&headers, uri.query()) else {
        return refused("an update ticket is required").into_response();
    };
    let verified = match server.computer_updates.verify_desktop_ticket(&ticket).await {
        Ok(verified) => verified,
        Err(TicketError::Expired) => return refused("the update ticket expired").into_response(),
        Err(TicketError::Invalid) => {
            return refused("the update ticket is not valid").into_response();
        }
    };
    match server
        .computer_updates
        .desktop_file(&filename, &verified)
        .await
    {
        Ok(DesktopOutcome::Ready(DesktopFile::Document(bytes))) => feed_document_response(bytes),
        Ok(DesktopOutcome::Ready(DesktopFile::Artifact(stored))) => {
            serve_cached_artifact(&server.computer_updates, stored, &headers).await
        }
        Ok(DesktopOutcome::Pending) | Err(UpdateError::Preparing) => update_pending(),
        Err(error) => update_refusal(error).into_response(),
    }
}

/// The `202` a caller polls until the artifact is cached.
fn update_pending() -> Response {
    let mut response = StatusCode::ACCEPTED.into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static(UPDATE_RETRY_AFTER));
    response
}

/// Maps a distributor refusal to the answer a client sees; the cause stays
/// in the server log.
fn update_refusal(error: UpdateError) -> ApiError {
    match error {
        UpdateError::NoSource => ApiError::not_found("this Space distributes no Computer update"),
        UpdateError::NoArtifact { .. } => ApiError::not_found(error.to_string()),
        UpdateError::Preparing => {
            ApiError::unavailable("the update package is still being prepared")
        }
        UpdateError::Source(_) | UpdateError::Upstream(_) => {
            ApiError::unavailable("the update source is unavailable; try again later")
        }
    }
}

/// The media type one downloaded update file carries.
fn update_content_type(filename: &str) -> &'static str {
    match filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("gz") => "application/gzip",
        Some("yml") | Some("yaml") => "text/yaml; charset=utf-8",
        Some("exe") => "application/vnd.microsoft.portable-executable",
        Some("dmg") => "application/x-apple-diskimage",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

/// An artifact body that returns its stream slot when the response ends.
struct PermittedStream {
    inner: ReadStream<tokio::fs::File>,
    _permit: OwnedSemaphorePermit,
}

impl futures_util::Stream for PermittedStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(context)
    }
}

/// Streams a cached artifact from local disk with its length and digest.
async fn serve_cached_artifact(
    updates: &Arc<crate::computer_updates::ComputerUpdates>,
    stored: crate::computer_updates::CachedArtifact,
    request_headers: &HeaderMap,
) -> Response {
    let etag = HeaderValue::from_str(&format!("\"{}\"", stored.sha256))
        .unwrap_or_else(|_| HeaderValue::from_static("\"\""));
    let unchanged = request_headers
        .get(IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|candidate| candidate.trim() == etag.to_str().unwrap_or(""))
        });
    if unchanged {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        response.headers_mut().insert(ETAG, etag);
        return response;
    }
    let Some(permit) = updates.stream_slot() else {
        return ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many concurrent update downloads; retry shortly",
        )
        .into_response();
    };
    let file = match tokio::fs::File::open(&stored.path).await {
        Ok(file) => file,
        Err(error) => {
            if error.kind() == std::io::ErrorKind::NotFound {
                updates.invalidate_artifact_path(&stored.path).await;
            }
            return ApiError::unavailable("the artifact is no longer cached; try again")
                .into_response();
        }
    };
    let mut response = Body::from_stream(PermittedStream {
        inner: ReadStream::new(file),
        _permit: permit,
    })
    .into_response();
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from(stored.size));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(update_content_type(&stored.filename)),
    );
    headers.insert(ETAG, etag);
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{}\"", stored.filename))
    {
        headers.insert(CONTENT_DISPOSITION, disposition);
    }
    response
}

/// Serves a feed document held in memory.
fn feed_document_response(bytes: Arc<[u8]>) -> Response {
    let length = bytes.len() as u64;
    let mut response = Body::from(Bytes::from_owner(bytes)).into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/yaml; charset=utf-8"),
    );
    response
}

/// Serves internal control requests only on a Cluster deployment, behind the
/// authenticated Gateway and its configured CIDR. A Local or Standalone Space
/// answers `404` for the whole tree: its owner applies control in-process and
/// it has no signed Gateway in front of it, so a loopback peer must not reach
/// `session-revoke`, `stop-workers`, or `unfreeze`.
async fn internal_gateway_guard(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if path == "/internal" || path.starts_with("/internal/") {
        // Only a Cluster Space Pod serves internal control requests, and only
        // behind the signed Gateway. A Local or Standalone Space answers 404
        // for the whole tree, so a loopback request cannot reach a follow-up
        // action such as `session-revoke` or `stop-workers`.
        if !server.proxy.deployment().is_cluster() {
            return StatusCode::NOT_FOUND.into_response();
        }
        let allowed = server.proxy.internal_allowed(
            peer.ip(),
            request.method(),
            request.uri(),
            request.headers(),
        );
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
    if server.space_id != id.to_string() {
        return StatusCode::NOT_FOUND.into_response();
    }
    server.wake();
    StatusCode::NO_CONTENT.into_response()
}

impl SpaceServer {
    /// Synchronizes installed built-in official plugins with this Neha release.
    ///
    /// Runs before the push cursor and Run recovery, so a resumed Run sees
    /// this build's embedded Skills. A failure never blocks serving the Space.
    async fn sync_builtin_plugins(&self) {
        let context = self.plane.dispatch_context(Id::new());
        crate::commands::command_root(crate::commands::sync_builtin_plugins(
            &context.plugins_env(),
        ))
        .await;
    }

    /// Validates the browser client, records the browser authority, recovers
    /// interrupted Runs, reconciles pairings and orphan Computer tokens, and
    /// issues the local start ticket before the listener serves traffic.
    ///
    /// Returns the Record cursor captured before recovery and the path of the
    /// local start ticket, when one was written.
    pub(crate) async fn prepare_for_running(
        &self,
        addr: SocketAddr,
    ) -> Result<(Seq, Option<PathBuf>), ServerError> {
        let home_root = self.home.root();
        let ticket_path = ticket::path(&self.home);
        let ticket_configuration = ticket::configuration_directory(&self.home);
        validate_client_directory(self, home_root, ticket_configuration.as_deref()).await?;
        let browser_authority = match &self.public_url {
            Some(public) => public.strip_prefix("https://").unwrap_or(public).to_owned(),
            None => format!("{}:{}", self.browser_host, addr.port()),
        };
        *self
            .browser_authority
            .lock()
            .expect("browser authority lock") = Some(browser_authority);
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.url = Some(format!("http://{addr}"));
        }
        // Sync installed built-in plugins before the cursor and recovery: a
        // resumed Run then sees this release's embedded Skills, and the push
        // follower does not announce a silent upgrade.
        self.sync_builtin_plugins().await;
        // Capture the cursor before recovery. A run that recovery fails during
        // startup is a RunFinished and belongs to this start's notification stream.
        let push_cursor = self.store.last_seq().await.map_err(ServerError::Store)?;
        recover_interrupted(&self.plane).await?;
        reconcile_pairings(self).await?;
        // The record is the truth about Computers: a token whose Computer the
        // replay does not hold is an orphan from a crash between a pairing's token
        // write and its append, and must not authenticate anything.
        let recorded: Vec<Id> = self
            .state
            .read()
            .map_err(|_| {
                ServerError::Store(StoreError::Corrupt("the Space state is locked".to_owned()))
            })?
            .computers
            .keys()
            .copied()
            .collect();
        self.identity
            .forget_unrecorded_computer_tokens(&recorded)
            .await?;
        // A local ticket binds one start of the Space: the previous start's
        // tickets are void before this one issues its own for the Admin.
        ticket::clear(&self.identity).await?;
        // The standard configuration directory is the only place the file lives.
        // A Space clears and writes only its own `spaces/<home-key>` folder, so
        // starting one Space never removes another Space's waiting ticket. When
        // neither XDG_CONFIG_HOME nor HOME names a directory no file ticket is
        // issued; a pairing takes its ticket from the signed-in CLI instead.
        if let Some(path) = &ticket_path {
            ticket::remove_file(path).await?;
        }
        let start_ticket = match (self.identity.owner_account().await?, ticket_path) {
            (Some(admin), Some(path)) => {
                let url = format!("http://{addr}");
                let start = ticket::issue_for_start(&self.identity, &path, admin.id, &url).await?;
                *self.start_ticket.lock().expect("start ticket lock") = Some(start.clone());
                Some(start)
            }
            (Some(_), None) | (None, _) => None,
        };
        Ok((push_cursor, start_ticket.map(|start| start.path)))
    }
}

async fn validate_client_directory(
    server: &SpaceServer,
    home_root: &Path,
    ticket_configuration: Option<&Path>,
) -> Result<(), ServerError> {
    validate_client_paths(
        server.ui.as_deref(),
        home_root,
        ticket_configuration,
        &server.protected_ui_paths,
    )
    .await
}

async fn validate_client_paths(
    ui: Option<&Path>,
    home_root: &Path,
    ticket_configuration: Option<&Path>,
    protected_ui_paths: &[PathBuf],
) -> Result<(), ServerError> {
    let Some(dir) = ui else {
        return Ok(());
    };
    let root = tokio::fs::canonicalize(dir)
        .await
        .map_err(|_| ServerError::Ui(dir.to_path_buf()))?;
    let index = tokio::fs::canonicalize(root.join("index.html"))
        .await
        .map_err(|_| ServerError::Ui(dir.to_path_buf()))?;
    if !index.starts_with(&root) || !index.is_file() {
        return Err(ServerError::Ui(dir.to_path_buf()));
    }
    let home = tokio::fs::canonicalize(home_root)
        .await
        .map_err(|_| ServerError::Ui(dir.to_path_buf()))?;
    if root.starts_with(&home) || home.starts_with(&root) {
        return Err(ServerError::UiOverlapsHome(dir.to_path_buf()));
    }
    // The standard configuration directory holds the plaintext local ticket
    // (and the saved Computer credential). A static root that can reach it
    // would serve the secret as a File, and the file's 0600 mode would not
    // stop the Space itself from reading it. The check is by path, so it also
    // covers a ticket folder the current start has not created yet.
    if let Some(config) = ticket_configuration {
        let config = resolve_path(config)
            .await
            .map_err(|_| ServerError::Ui(dir.to_path_buf()))?;
        if root.starts_with(&config) || config.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.to_path_buf()));
        }
    }
    // Any credential file (`NEHA_CREDENTIAL`) or daemon machine configuration
    // directory (`NEHA_COMPUTER_HOME`) configured at startup is hidden from
    // static UI serving so an unauthenticated caller can never read it.
    for protected in protected_ui_paths {
        let resolved = resolve_path(protected)
            .await
            .map_err(|_| ServerError::Ui(dir.to_path_buf()))?;
        if root.starts_with(&resolved) || resolved.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.to_path_buf()));
        }
        // If a symlinked credential file resolved into another directory,
        // protect its resolved parent directory too.
        if tokio::fs::metadata(&resolved)
            .await
            .is_ok_and(|metadata| metadata.is_file())
            && let Some(parent) = resolved.parent()
            && (root.starts_with(parent) || parent.starts_with(&root))
        {
            return Err(ServerError::UiOverlapsConfiguration(dir.to_path_buf()));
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
    let fenced = server.is_fenced();
    if fenced {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "fenced"})),
        )
            .into_response()
    } else if server.is_closed() {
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
    let Some(expected) = server.metrics_token() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if method != axum::http::Method::GET {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(axum::http::header::ALLOW, "GET")],
        )
            .into_response();
    }
    let supplied = neha_net::credentials::request_credential(&headers)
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
            .record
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

/// Answers the unauthenticated Deployment facts a Space browser page reads
/// before connecting: UX mode, Address mode, Deployment mode, and the Control
/// Plane's `root_origin`.
///
/// Deliberately carries no `space_id`, `space_name`, or Account/Member data so
/// an unauthenticated caller learns no tenant identity.
async fn space_bootstrap(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
) -> Result<Json<neha_space_api::SpaceBootstrap>, ApiError> {
    let ux_mode = match server.plane.config.policy.ux_mode {
        crate::config::UxMode::Single => neha::deployment::UxMode::Single,
        crate::config::UxMode::Multi => neha::deployment::UxMode::Multi,
    };
    let (address_mode, root_origin) = match &server.plane.config.policy.address_mode {
        crate::config::AddressMode::SingleOrigin { .. } => {
            let resolved = resolve_headers(&server, &headers).ok_or_else(|| {
                ApiError::unavailable("the Deployment root origin is unavailable")
            })?;
            (
                neha::deployment::AddressMode::SingleOrigin,
                resolved.origin.trim_end_matches('/').to_owned(),
            )
        }
        crate::config::AddressMode::Subdomain { .. } => {
            let root = server
                .authority
                .root_origin(&server.space_id)
                .await
                .map_err(|_| ApiError::unavailable("the Deployment root origin is unavailable"))?
                .ok_or_else(|| {
                    ApiError::unavailable("the Deployment root origin is unavailable")
                })?;
            let root = root.trim_end_matches('/').to_owned();
            if root.is_empty() {
                return Err(ApiError::unavailable(
                    "the Deployment root origin is unavailable",
                ));
            }
            (neha::deployment::AddressMode::Subdomain, root)
        }
    };
    let deployment_mode = match server.proxy.deployment() {
        crate::config::DeploymentMode::Local => neha::deployment::DeploymentMode::Local,
        crate::config::DeploymentMode::Standalone => neha::deployment::DeploymentMode::Standalone,
        crate::config::DeploymentMode::Cluster => neha::deployment::DeploymentMode::Cluster,
    };
    let direct_invitations = server
        .authority
        .direct_invitations_enabled(&server.space_id)
        .await
        .unwrap_or(false);
    // A Space page never calls the Control Plane's config endpoint, so the
    // distribution plan rides along here. A refusal reads as "no native
    // download", never as a stale or partial list.
    let client_downloads = server
        .authority
        .client_downloads(&server.space_id)
        .await
        .ok()
        .flatten();
    let client_downloads_disabled = server
        .authority
        .client_downloads_disabled(&server.space_id)
        .await
        .ok()
        .flatten();
    // The Webhook ingress is reachable wherever this Space's own origin is.
    // A Local Space may additionally serve one external origin through a
    // trusted proxy; without one only the local `neha automation fire`
    // command can trigger an Automation, so no looping-back URL is offered.
    let (webhook_reachability, webhook_base_origin) = match deployment_mode {
        neha::deployment::DeploymentMode::Local => match server
            .external_origin
            .as_deref()
            .map(|origin| origin.trim_end_matches('/'))
            .filter(|origin| !origin.is_empty())
        {
            Some(origin) => (
                neha_space_api::bootstrap::WebhookReachability::Relay,
                Some(origin.to_owned()),
            ),
            None => (
                neha_space_api::bootstrap::WebhookReachability::LocalOnly,
                None,
            ),
        },
        _ => {
            let origin = server.browser_origin();
            let origin = origin.trim_end_matches('/');
            (
                neha_space_api::bootstrap::WebhookReachability::Public,
                (!origin.is_empty()).then(|| origin.to_owned()),
            )
        }
    };
    Ok(Json(neha_space_api::SpaceBootstrap {
        ux_mode,
        address_mode,
        deployment_mode,
        // Omitting the mode default (`deployment_mode != local`) keeps existing
        // bootstrap readers byte-compatible; only a Hosted override such as
        // `require_email = false` is emitted.
        require_email: (server.plane.config.policy.security.require_email
            != (deployment_mode != neha::deployment::DeploymentMode::Local))
            .then_some(server.plane.config.policy.security.require_email),
        root_origin,
        direct_invitations: Some(direct_invitations),
        // The default policy permits private endpoints; only its explicit
        // prohibition changes the client's SSH form. Omitting the default
        // keeps older bootstrap readers byte-compatible.
        allow_private_endpoints: (!server.plane.config.policy.security.allow_private_endpoints)
            .then_some(server.plane.config.policy.security.allow_private_endpoints),
        public_pages_enabled: Some(
            server
                .plane
                .config
                .public_pages_enabled(server.proxy.deployment()),
        ),
        document_preview: Some(neha_computer::document_preview_available()),
        client_downloads,
        client_downloads_disabled,
        webhook_reachability: Some(webhook_reachability),
        webhook_base_origin,
    }))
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
        // A Computer is online exactly as its view says: an SSH Computer while
        // this process last reached it, a Local or worker-backed Hosted one
        // while its channel is up, and a process-local Hosted one whenever the
        // Space is.
        let online = |computer: &neha_record::state::ComputerView| match computer.kind.as_str() {
            "ssh" => matches!(
                server.plane.ssh.status(computer.id),
                neha_ssh::SshStatus::Connected | neha_ssh::SshStatus::Ready
            ),
            "local" => server.links.online(computer.id),
            "hosted" => !server.links.hosted_workers() || server.links.online(computer.id),
            _ => true,
        };
        let computers = json!({
            "online": state.computers.values().filter(|computer| online(computer)).count(),
            "offline": state.computers.values().filter(|computer| !online(computer)).count(),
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
            "schema_version": neha_record_sql::schema::build_schema_version(),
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
            "metrics_enabled": server.metrics_token().is_some(),
        },
    })))
}

/// Reconciles Space-local Membership projections with the Record.
///
/// The Control Plane owns Account admission. A crash can leave a projected
/// Membership whose join Event never reached this Record; that projection is
/// dropped. The Record decides every role, and a recorded User without a
/// Membership projection refuses startup rather than serving broken authority.
/// Reads the fixed Hosted Compute rate for a deployment with no Control Plane.
///
/// `$0/hr` (Free) is the default. A malformed value warns and keeps Free
/// rather than refusing to start the Space; Local deployments never read it.
fn hosted_compute_fixed_policy() -> neha::usage::ComputePolicy {
    let Some(raw) = std::env::var("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    else {
        return neha::usage::ComputePolicy::free();
    };
    match neha::usage::parse_usd_to_micro_usd(&raw) {
        Ok(rate_micro_usd_per_hour) => neha::usage::ComputePolicy {
            rate_micro_usd_per_hour,
            paused: false,
        },
        Err(error) => {
            tracing::warn!(
                target: "neha::space",
                event = "space.compute_rate_invalid",
                rate = %raw,
                error = %error,
                "ignoring an invalid NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR; Hosted Compute stays Free"
            );
            neha::usage::ComputePolicy::free()
        }
    }
}

async fn reconcile_identity(
    identity: &Identity,
    recorded: &std::collections::HashMap<Id, neha::role::Role>,
) -> Result<(), ServerError> {
    let accounts = identity.account_ids().await?;
    for account in &accounts {
        if !recorded.contains_key(account) {
            identity.forget_delegated_account(*account).await?;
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
async fn reconcile_pairings(server: &SpaceServer) -> Result<(), ServerError> {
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
    plane: &CommandPlane,
    run: neha_record::state::RunView,
) -> Result<neha_record::state::RunView, StoreError> {
    let store = plane.store.as_ref();
    let state = &plane.state;
    let actions: Vec<neha_record::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| {
            !action.finished
                && action.status == neha::record::ActionStatus::Unknown
                && action.server.is_none()
                && neha_loop::tools::is_space_management(&action.tool)
                && !neha_loop::tools::is_space_management_read(&action.tool)
        })
        .cloned()
        .collect();
    for action in actions {
        let command = Id::from_deterministic(0, &[b"space-tool", action.id.as_uuid().as_bytes()]);
        // The record must be this call's own answer: the fingerprint binds the
        // id to the tool and its arguments.
        let Ok(neha_loop::tools::Call::Space(neha_loop::tools::SpaceCall::SpaceManagement(call))) =
            neha_loop::tools::parse(&action.tool, &action.arguments.to_string())
        else {
            continue;
        };
        let expected = neha_bot::run::management_call::tool_fingerprint(&call);
        // A single command records its answer under the action's own id. A
        // composed Board write records the answer after its steps, so a stop
        // in between leaves every step command behind; rebuild the answer from
        // them rather than failing the Run it already executed.
        let result = match store.command(command).await? {
            Some(record) => {
                if record.fingerprint != expected {
                    continue;
                }
                let Some(result) = record.result else {
                    continue;
                };
                result
            }
            None => {
                let Some(result) = crate::commands::management::recover_composite(
                    plane, action.id, run.acting, run.bot, run.chat, &call, &expected,
                )
                .await?
                else {
                    continue;
                };
                result
            }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestartTier {
    Tier1,
    Tier2,
}

/// What one restart-closure candidate resolves to.
enum RestartClosureDecision {
    /// Close the step and continue the same Run.
    Tier(RestartTier),
    /// Pause at Tier 3 with a fixed reason the client and channels recognize.
    Pause(&'static str),
    /// Keep the existing recovery path, which fails closed with its own
    /// reason.
    KeepExistingPath,
}

/// The result of trying to close one recovered Run's current step.
struct RestartStepOutcome {
    run: neha_record::state::RunView,
    pause_reason: Option<&'static str>,
}

/// Closes the current unfinished step of one recovered Run when its last
/// started action never returned and every restart guard allows it.
///
/// Returns the refreshed Run when it was closed, or the input Run unchanged
/// when the Run must stay on the existing recovery path (which fails it
/// closed, or verifies a Home Computer `write_file`).
async fn close_restart_step_if_safe(
    plane: &CommandPlane,
    run: neha_record::state::RunView,
    boot_id: Id,
    now: Timestamp,
    restart_storm_blocked: bool,
) -> Result<RestartStepOutcome, StoreError> {
    let store = plane.store.as_ref();
    let state = &plane.state;
    // Cheap pre-check before loading any SQL rows: there must be exactly one
    // unfinished action, in the current step, that the existing recovery
    // path cannot verify from disk.
    let candidate = {
        let next_step = run.steps.last().map_or(1, |step| step.index + 1);
        let mut unfinished = run.actions.iter().filter(|action| !action.finished);
        let action = unfinished.next();
        match action {
            Some(action)
                if unfinished.next().is_none()
                    && action.step == next_step
                    && action.server.is_none()
                    && !a_write_can_be_verified(action) =>
            {
                Some(action.clone())
            }
            _ => None,
        }
    };
    let Some(action) = candidate else {
        return Ok(RestartStepOutcome {
            run,
            pause_reason: None,
        });
    };
    let safety = restart_safety(&action.tool);
    if !matches!(
        safety,
        RestartSafety::ReadOnly | RestartSafety::InspectableMutating
    ) {
        return Ok(RestartStepOutcome {
            run,
            pause_reason: None,
        });
    }
    let approvals = store.reader().approvals_for_run(run.id).await?;
    let closure = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        plan_restart_step_closure(&state, &run, &approvals, &commands::McpCatalog::default())
    };
    let Some(closure) = closure else {
        return Ok(RestartStepOutcome {
            run,
            pause_reason: None,
        });
    };
    let tier = match classify_restart_closure(
        plane,
        &run,
        &closure,
        &approvals,
        safety,
        now,
        restart_storm_blocked,
    )
    .await?
    {
        RestartClosureDecision::Tier(tier) => tier,
        RestartClosureDecision::Pause(reason) => {
            return Ok(RestartStepOutcome {
                run,
                pause_reason: Some(reason),
            });
        }
        RestartClosureDecision::KeepExistingPath => {
            return Ok(RestartStepOutcome {
                run,
                pause_reason: None,
            });
        }
    };
    let last_activity = run_last_activity(state, &run);
    let downtime =
        last_activity.and_then(|last_activity| restart_downtime_minutes(now, last_activity));
    let (marker, output) = match tier {
        RestartTier::Tier1 => (
            RESTART_UNKNOWN_TIER1_MARKER,
            restart_unknown_tier1_output(downtime),
        ),
        RestartTier::Tier2 => (
            RESTART_UNKNOWN_TIER2_MARKER,
            restart_unknown_tier2_output(&closure.action.tool, downtime),
        ),
    };
    let drafts = vec![
        restart_action_finished_draft(&run, &closure.action, marker, output),
        restart_run_step_draft(&run, &closure),
    ];
    let key = format!("recover.restart:{boot_id}:{}:{}", run.id, closure.action.id);
    let command = Id::from_deterministic(
        0,
        &[
            b"recover.restart",
            boot_id.as_uuid().as_bytes(),
            run.id.as_uuid().as_bytes(),
            closure.action.id.as_uuid().as_bytes(),
        ],
    );
    store
        .append(AppendRequest::new(command, key, drafts).with_at(now))
        .await?;
    let refreshed = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?
        .runs
        .get(&run.id)
        .cloned();
    Ok(RestartStepOutcome {
        run: refreshed.unwrap_or(run),
        pause_reason: None,
    })
}

/// Classifies one restart-closure candidate into Tier 1 or Tier 2, or a
/// Tier 3 pause decision.
#[allow(clippy::too_many_arguments)]
async fn classify_restart_closure(
    plane: &CommandPlane,
    run: &neha_record::state::RunView,
    closure: &RestartStepClosure,
    approvals: &[neha_record::state::ApprovalView],
    safety: RestartSafety,
    now: Timestamp,
    restart_storm_blocked: bool,
) -> Result<RestartClosureDecision, StoreError> {
    let store = plane.store.as_ref();
    let state = &plane.state;
    let action = &closure.action;
    // External MCP tools and high-risk or record-handled tools never close
    // here.
    if action.server.is_some() {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    if !matches!(
        safety,
        RestartSafety::ReadOnly | RestartSafety::InspectableMutating
    ) {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    // An action that actually passed a human Approval card pauses for the
    // User. A routine tool allowed by `Run directly` or a lasting Allow rule
    // has no Approval row and stays eligible.
    if approvals.iter().any(|approval| {
        approval.run == run.id
            && (approval.action == action.id
                || (approval.step == closure.step && approval.index == closure.action_position))
    }) {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    let (tier1_count, tier2_count) = restart_recovered_counts(&run.actions);
    if tier1_count + tier2_count >= 2 {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    if safety == RestartSafety::ReadOnly {
        return Ok(RestartClosureDecision::Tier(RestartTier::Tier1));
    }
    // Tier 2 guardrails.
    if tier2_count >= 1 {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    if neha_record::state::taint::run_external_tainted_reader(&store.reader(), state, run.id).await
    {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    let source_allowed = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        match run.origin {
            neha::record::RunOrigin::User => state.attended(run) || run.origin_attended,
            neha::record::RunOrigin::BoardTask => true,
            neha::record::RunOrigin::Subagent | neha::record::RunOrigin::SubagentDelivery => {
                run.origin_attended || neha_record::state::clean_owner_schedule(&state, run)
            }
            neha::record::RunOrigin::ProcessEvent => {
                run.origin_attended
                    || (run.external_taint == Some(false)
                        && neha_record::state::clean_owner_schedule(&state, run))
            }
            neha::record::RunOrigin::Automation => {
                neha_record::state::clean_owner_schedule(&state, run)
            }
        }
    };
    if !source_allowed {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    let Some(last_activity) = run_last_activity(state, run) else {
        return Ok(RestartClosureDecision::KeepExistingPath);
    };
    if shared_container_moved_on(&store.reader(), state, run, last_activity).await? {
        return Ok(RestartClosureDecision::KeepExistingPath);
    }
    // Only a closure that would otherwise continue at Tier 2 can pause for a
    // storm or stale outage; a storm is the more actionable fact when both
    // apply.
    if restart_storm_blocked {
        return Ok(RestartClosureDecision::Pause(RESTART_STORM_PAUSE_REASON));
    }
    let elapsed_us = now
        .as_microseconds()
        .saturating_sub(last_activity.as_microseconds());
    let window_minutes = match run.origin {
        neha::record::RunOrigin::BoardTask
        | neha::record::RunOrigin::ProcessEvent
        | neha::record::RunOrigin::SubagentDelivery
        | neha::record::RunOrigin::Subagent => 30,
        _ => 15,
    };
    if elapsed_us > window_minutes * 60 * 1_000_000 {
        return Ok(RestartClosureDecision::Pause(RESTART_STALE_PAUSE_REASON));
    }
    Ok(RestartClosureDecision::Tier(RestartTier::Tier2))
}

/// Returns the last recorded event time of one active Run, falling back to
/// the start and queue times a record written without it carries.
fn run_last_activity(
    state: &neha_record::state::SharedState,
    run: &neha_record::state::RunView,
) -> Option<Timestamp> {
    state
        .read()
        .ok()
        .and_then(|state| state.run_activity.get(&run.id).copied())
        .or(run.started_at)
        .or(run.queued_at)
}

/// Returns the whole minutes a Run was offline when the outage passed one
/// minute, so the Model can judge time-sensitive state.
fn restart_downtime_minutes(now: Timestamp, last_activity: Timestamp) -> Option<u64> {
    let elapsed_us = now
        .as_microseconds()
        .saturating_sub(last_activity.as_microseconds());
    if elapsed_us <= 60_000_000 {
        return None;
    }
    Some(
        u64::try_from((elapsed_us.saturating_add(30_000_000)) / 60_000_000)
            .unwrap_or(u64::MAX)
            .max(1),
    )
}

/// Returns whether a shared Group or Board Thread moved on after this Run's
/// last recorded event: a newer successful top-level Run, or a newer human
/// Message.
async fn shared_container_moved_on(
    reader: &neha_record::store::StoreReader,
    state: &neha_record::state::SharedState,
    run: &neha_record::state::RunView,
    last_activity: Timestamp,
) -> Result<bool, StoreError> {
    let (shared, thread) = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        (
            neha_record::state::StateAccess::is_shared_container(&*state, run.chat),
            state.run_thread(run),
        )
    };
    if !shared {
        return Ok(false);
    }
    if reader
        .thread_has_newer_succeeded_run(run.chat, thread, run.id, run.seq, last_activity)
        .await?
    {
        return Ok(true);
    }
    let messages = reader
        .messages_after(run.chat, Some(thread), run.seq, None)
        .await?;
    Ok(messages
        .iter()
        .any(|message| matches!(message.author, Author::User(_)) && message.at > last_activity))
}

fn restart_action_finished_draft(
    run: &neha_record::state::RunView,
    action: &neha_record::state::ActionView,
    marker: &str,
    output: String,
) -> EventDraft {
    EventDraft::new(
        EventKind::ActionFinished,
        Author::Bot(run.bot),
        json!({
            "run": run.id,
            "step": action.step,
            "action": action.id,
            "tool": action.tool,
            "server": serde_json::Value::Null,
            "status": neha::record::ActionStatus::Unknown,
            "output": output,
            "truncated": false,
            "omitted_bytes": 0,
            "shell": serde_json::Value::Null,
            "error": marker,
            "image": serde_json::Value::Null,
            "observation_required": false,
        }),
    )
    .acting(run.acting)
}

fn restart_run_step_draft(
    run: &neha_record::state::RunView,
    closure: &RestartStepClosure,
) -> EventDraft {
    let mut data = json!({
        "run": run.id,
        "step": closure.step,
        "usage": closure.usage,
        "tool_calls": closure.tool_calls,
        "skipped": closure.skipped,
    });
    if !closure.web_activities.is_empty() {
        data["web_activities"] = json!(closure.web_activities);
    }
    EventDraft::new(EventKind::RunStep, Author::Bot(run.bot), data).acting(run.acting)
}

/// Finishes runs the previous Space run left working.
///
/// A one-shot run is answered or failed; it is never silently dropped. The
/// Bot says the work was interrupted and the command that started the run
/// receives that failure as its result. This runs after the Space owns its
/// port and before it serves, so a start that cannot listen writes nothing.
async fn recover_interrupted(plane: &CommandPlane) -> Result<(), StoreError> {
    let store = plane.store.as_ref();
    let state = &plane.state;
    let boot_id = Id::new();
    let now = plane.clock().now();
    let restart_since =
        Timestamp::from_microseconds(now.as_microseconds().saturating_sub(10 * 60 * 1_000_000))
            .unwrap_or(Timestamp::UNIX_EPOCH);
    let restart_storm_blocked = store
        .reader()
        .recent_restart_recovery_boot_count(restart_since)
        .await?
        >= 2;
    // A run whose action waited keeps waiting when its approval is undecided;
    // an allowed one is left for the pump to resume. Anything else that was
    // still running when the Space stopped is recovered from its record: the
    // pump replays the completed steps and verifies or refuses an action that
    // started and never returned. A record that cannot be replayed fails the
    // run here, with its own message, instead of being dropped or rerun.
    let candidate_ids: Vec<Id> = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        state
            .runs
            .values()
            .filter(|run| {
                run.status == neha_record::state::RunStatus::Running
                    || neha_record::state::waits::startup_screen_resume(run).is_some()
            })
            .map(|run| run.id)
            .collect()
    };
    let latest_approvals = store
        .reader()
        .latest_approvals_for_runs(&candidate_ids)
        .await?;
    let mut vault_requests_by_run: HashMap<Id, Vec<neha_record::state::VaultRequestView>> =
        HashMap::new();
    for request in store
        .reader()
        .vault_requests_for_runs(&candidate_ids)
        .await?
    {
        vault_requests_by_run
            .entry(request.run)
            .or_default()
            .push(request);
    }
    let mut interrupted: Vec<neha_record::state::RunView> = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        state
            .runs
            .values()
            .filter(|run| {
                let vault_reqs = vault_requests_by_run
                    .get(&run.id)
                    .map_or(&[][..], Vec::as_slice);
                neha_record::state::waits::needs_startup_recovery_with(
                    &state,
                    run,
                    latest_approvals.get(&run.id),
                    vault_reqs,
                )
            })
            .cloned()
            .collect()
    };
    interrupted.sort_by_key(|run| run.seq);
    let mut resumed = 0u64;
    let mut failed = 0u64;
    let mut quiet = 0u64;
    for run in interrupted {
        // A cascade from an earlier item may have ended this Run since the
        // snapshot above. Processing the stale copy again would write a second
        // end for a Run that is already gone.
        let latest_approval = store
            .reader()
            .latest_approvals_for_runs(&[run.id])
            .await?
            .remove(&run.id);
        let run_vault_reqs = store.reader().vault_requests_for_run(run.id).await?;
        {
            let state = state
                .read()
                .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
            if state.runs.get(&run.id).is_none_or(|current| {
                !neha_record::state::waits::needs_startup_recovery_with(
                    &state,
                    current,
                    latest_approval.as_ref(),
                    &run_vault_reqs,
                )
            }) {
                continue;
            }
        }
        if run.quiet {
            // Quiet checks recover through their recorded Action in the run
            // pump. The generic Model-reply recovery would invent a Message.
            state
                .write()
                .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?
                .mark_startup_recovered(run.id);
            quiet += 1;
            continue;
        }
        // A management write records its own command before the loop records
        // the action's result. A stop in between leaves an action that already
        // happened; the command's result answers it so recovery resumes.
        let run = record_recovered_management(plane, run).await?;
        // A run that stood aside resumes once no User can hold the screen it
        // waited for: control is live state and the previous Space process is
        // gone. Its first request reads the sentence the wait implies, and the
        // resume is recorded so a later restart reads the run as working.
        let resume = neha_record::state::waits::startup_screen_resume(&run);
        // A non-quiet Run whose current step's last started action never
        // returned can close that step and continue in the same Run when its
        // tool and guards allow it. The closure is written atomically before
        // any pump wakes, so a restart in between still reads the same record.
        let RestartStepOutcome { run, pause_reason } = if resume.is_none() {
            close_restart_step_if_safe(plane, run, boot_id, now, restart_storm_blocked).await?
        } else {
            RestartStepOutcome {
                run,
                pause_reason: None,
            }
        };
        if let Some(reason) = pause_reason {
            fail_interrupted(plane, &run, reason, true).await?;
            failed += 1;
            continue;
        }
        let allowed_origins = commands::runs::link_allowed_origins(plane);
        #[cfg(test)]
        let plan = neha_bot::run::prepare_recovery_snapshot(
            store,
            state,
            &run,
            &commands::McpCatalog::default(),
            &std::collections::HashMap::new(),
            &allowed_origins,
            commands::runs::hosted_computer_availability_for_run(
                plane.worker_runtime.as_deref(),
                state,
                &run,
            ),
        )
        .await;
        #[cfg(not(test))]
        let plan = commands::prepare_recovery(
            store,
            state,
            &run,
            &commands::McpCatalog::default(),
            &std::collections::HashMap::new(),
            &allowed_origins,
            commands::runs::hosted_computer_availability_for_run(
                plane.worker_runtime.as_deref(),
                state,
                &run,
            ),
        )
        .await;
        match plan {
            Ok(plan) => {
                if let Some((reason, instruction)) = resume {
                    let drafts = vec![crate::screens::run_resumed_draft(&run, reason, instruction)];
                    record_startup_events(store, state, format!("run.resume:{}", run.id), drafts)
                        .await?;
                }
                let mut state = state
                    .write()
                    .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
                if matches!(plan, RecoveryPlan::Final { .. }) {
                    state.mark_final_recovered(run.id);
                } else if resume.is_none() {
                    state.mark_startup_recovered(run.id);
                }
                resumed += 1;
            }
            Err(reason) => {
                fail_interrupted(plane, &run, &reason, false).await?;
                failed += 1;
            }
        }
    }

    if resumed > 0 || failed > 0 {
        tracing::warn!(
            target: "neha::runs",
            event = "run.recovery_summary",
            resumed,
            interrupted = failed,
            quiet,
            "the Space recovered runs left working by the previous start"
        );
    }

    Ok(())
}

/// Appends and applies events a start records before it serves. Returns
/// whether the record took them.
async fn record_startup_events(
    store: &ProjectedStore,
    _state: neha_record::state::StateRef<'_>,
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

/// Records an interrupted run the record cannot replay as failed.
async fn fail_interrupted(
    plane: &CommandPlane,
    run: &neha_record::state::RunView,
    reason: &str,
    settle_backlog: bool,
) -> Result<(), StoreError> {
    let store = plane.store.as_ref();
    let state = &plane.state;
    let message = run.subagent.is_none().then(Id::new);
    let text = format!("I could not continue after the interruption: {reason}.");
    let error = stopped_before_finish_error(reason);
    let usage = known_usage(state, run.id);
    let automation = state.read().ok().and_then(|state| state.automation_of(run));
    // Rebuild both taint levels from the record so an inherited prior-trace
    // taint survives a restart; an unreadable record fails closed.
    let taint = neha_bot::run::auto_review::run_taint(store, state, run.id).await;
    let pending_approval =
        neha_bot::run::drafts::load_pending_approvals_for_runs(&store.reader(), state, &[run.id])
            .await?
            .remove(&run.id);
    let mut drafts = Vec::new();
    if let Some(expired) = state.read().ok().and_then(|state| {
        neha_bot::run::drafts::close_pending_approval_draft_with(
            &state,
            run.id,
            pending_approval.as_ref(),
        )
    }) {
        drafts.push(expired);
    }
    if let Some(expired) = state
        .read()
        .ok()
        .and_then(|state| neha_bot::run::drafts::close_pending_question_draft(&state, run.id))
    {
        drafts.push(expired);
    }
    if let Ok(state) = state.read() {
        let live = state.runs.get(&run.id).unwrap_or(run);
        drafts.extend(neha_bot::run::drafts::unfinished_action_drafts(
            &state, live,
        ));
    }
    if let Some(message) = message {
        drafts.push(
            MessageDraft::bot_reply(run.bot, run.acting, run.chat, message, text, run.id)
                .automation(automation)
                .into_draft(),
        );
    }
    drafts.push(neha_bot::run::finish_run_with_code(
        run.bot,
        run.acting,
        run.id,
        neha_record::state::RunStatus::Failed,
        message,
        usage,
        Some(error),
        Some(neha::model::RunFailureCode::Interrupted),
        Some(taint.tainted),
        Some(taint.external),
        false,
    ));
    if run.subagent.is_none() && settle_backlog {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        for queued in crate::commands::runs::queued_lane_backlog(&state, run) {
            drafts.extend(neha_bot::run::drafts::stop_run_drafts_with(
                &state, &queued, None,
            ));
        }
    }
    let request = AppendRequest::new(Id::new(), format!("recover:{}", run.id), drafts);
    store.append(request).await?;
    if run.subagent.is_none() && settle_backlog {
        // A paused lane stays quiet after the start: pending deferred wakes in
        // its scope would otherwise bring a fresh Run up on the first tick.
        crate::commands::deferred_wake::cancel_pending_scope_core(
            &plane.core(),
            run.chat,
            run.thread_id,
            Some(run.bot),
            None,
        )
        .await;
    }
    tracing::warn!(
        target: "neha::runs",
        event = "run.interrupted",
        run_id = %run.id,
        reason = %reason,
        "a run could not continue after the interruption"
    );

    Ok(())
}

#[cfg(test)]
mod projected_store_tests {
    use super::*;

    #[tokio::test]
    async fn direct_file_staging_routes_are_not_registered() {
        use axum::body::Body;
        use axum::http::{Method, Request};
        use tower::ServiceExt as _;

        let directory = tempfile::tempdir().unwrap();
        let server = Arc::new(
            SpaceServer::open(Home::open(directory.path()).unwrap())
                .await
                .unwrap(),
        );
        for path in ["/api/files/staging", "/api/files/staging/abc/promote"] {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(axum::http::header::HOST, &server.browser_host)
                .body(Body::empty())
                .unwrap();
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            ));
            let response = server.router().oneshot(request).await.unwrap();
            assert!(
                matches!(
                    response.status(),
                    axum::http::StatusCode::NOT_FOUND | axum::http::StatusCode::METHOD_NOT_ALLOWED
                ),
                "{path}: {}",
                response.status()
            );
        }
    }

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
        let encoded = serde_json::to_vec(&state).unwrap();
        let decoded: SpaceState = serde_json::from_slice(&encoded).unwrap();

        let workspaces = hosted_workspace_overlay(&home, &decoded, HostedBackend::Local, None);

        assert_eq!(workspaces[&computer], home.workspace_dir(computer));
        assert_eq!(
            decoded.computers[&computer].working_dir,
            "/old/snapshot/workspace"
        );
    }

    #[test]
    fn a_worker_backed_overlay_names_the_supervisor_workspace_layout() {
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
                "name": "Worker",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );

        let workspaces = hosted_workspace_overlay(&home, &state, HostedBackend::Worker, None);

        assert_eq!(
            workspaces[&computer],
            PathBuf::from(crate::workers::workspace_path(None, computer))
        );
        assert!(
            !home.workspace_dir(computer).exists(),
            "a Worker-backed Computer keeps its Workspace with the Supervisor"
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
        let workspaces = hosted_workspace_overlay(&home, &state, HostedBackend::Missing, None);

        assert!(
            workspaces.is_empty(),
            "no Hosted Workspace path exists without a backend"
        );
        assert!(
            !home.workspace_dir(computer).exists(),
            "startup must not create a host directory for a worker-backed Computer"
        );
    }

    #[tokio::test]
    async fn the_command_plane_and_projected_store_share_one_state() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());

        assert!(Arc::ptr_eq(&server.store, &server.plane.store));
        assert!(server.store.shared_state().ptr_eq(&server.state));
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[tokio::test]
    async fn metrics_and_diagnostics_use_projected_run_rows() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let database = home.db_path();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());
        server.set_metrics_token_for_test(Some("projection-metrics-token"));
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
                "INSERT INTO runs (\
                     run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,\
                     status, started_seq, seq, usage_seq, cwd_writable, usage_uncached_input,\
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning,\
                     steps_json, plan_json, delivered\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'user', 0, ?, ?, ?, ?, 0, 1, 2, 3, 4, 5, \
                           '[]', '[]', 0)",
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
                "INSERT INTO approvals (\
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
        sqlx::query("ALTER TABLE approvals RENAME TO approvals_saved")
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
        sqlx::query("ALTER TABLE approvals_saved RENAME TO approvals")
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
            channel_kind: None,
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
    async fn a_pod_drain_keeps_the_space_open_until_the_handoff_ends() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());

        server.begin_pod_drain();
        assert!(server.pod_draining());
        assert!(
            !server.is_closed(),
            "a drain keeps the Space serving; only close() refuses work"
        );

        // The unload closes last, and a socket handler still reads the marker
        // to choose the standard 1012 answer.
        server.close();
        assert!(server.is_closed());
        assert!(server.pod_draining(), "the drain marker survives the close");
    }
}

#[cfg(test)]
mod space_options_tests {
    use super::*;

    #[test]
    fn the_environment_fills_every_option_a_local_open_needs() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let options = SpaceOptions::from_env(home).expect("the startup environment");

        assert!(options.ui.is_none());
        assert!(
            options.delegated.is_none(),
            "a local open carries no Hosting seams"
        );
        assert_eq!(options.tool_timeout, neha_computer::local::DEFAULT_TIMEOUT);
        assert_eq!(
            options.proxy.deployment(),
            DeploymentMode::from_env_lookup(|name| std::env::var_os(name)).unwrap()
        );
    }

    #[tokio::test]
    async fn a_graceful_stop_waits_for_the_outbound_flushes() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let server = Arc::new(
            SpaceServer::open_with(SpaceOptions::from_env(home).unwrap())
                .await
                .unwrap(),
        );
        server.begin_outbound_flush();
        server.begin_push_flush();
        let mut stopping = server.subscribe_channel_stopping();
        let mut waiter = {
            let server = Arc::clone(&server);
            tokio::spawn(
                async move { server.wait_for_outbound_flush(Duration::from_secs(2)).await },
            )
        };
        server.close();
        assert!(
            stopping.recv().await.is_ok(),
            "close tells the outbound loop to flush"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut waiter)
                .await
                .is_err(),
            "shutdown waits until the outbound loop marks its flush done"
        );
        server.mark_outbound_flushed();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut waiter)
                .await
                .is_err(),
            "shutdown still waits for the push follower to flush"
        );
        server.mark_push_flushed();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("the waiter is released")
            .unwrap();
    }

    #[tokio::test]
    async fn the_options_constructor_opens_a_working_space() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let server = SpaceServer::open_with(SpaceOptions::from_env(home).unwrap())
            .await
            .unwrap();

        assert!(server.state.read().unwrap().users.is_empty());
        drop(server);
    }

    #[tokio::test]
    async fn from_plan_threads_preloaded_kek_and_workers_without_env() {
        let kek_hex = "42".repeat(32);
        let values = [
            ("NEHA_DEPLOYMENT_MODE", "standalone"),
            ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
            ("NEHA_KEK", kek_hex.as_str()),
            ("NEHA_WORKERS_DISABLED", "true"),
            ("NEHA_CONTAINERIZED", "1"),
        ];
        let plan = DeploymentPlan::from_env_lookup(Storage::Local, false, None, true, |name| {
            values
                .iter()
                .find_map(|(k, v)| (*k == name).then(|| std::ffi::OsString::from(v)))
        })
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let mut options = SpaceOptions::from_plan(home, &plan);
        assert!(options.kek.is_some());
        assert!(options.workers.is_disabled());
        assert!(options.containerized);
        assert!(
            options
                .database_plan
                .as_ref()
                .is_some_and(crate::config::DatabasePlan::is_postgres)
        );
        // Exercise the in-process KEK and worker wiring without needing a live PostgreSQL server.
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);

        let server = SpaceServer::open_with(options).await.unwrap();
        let record = server.store.record();
        assert!(
            record
                .master_key(record.space_scope())
                .await
                .unwrap()
                .is_some()
        );
        assert!(server.local_hosted.is_none());
    }

    #[tokio::test]
    async fn settle_board_tasks_skips_tasks_whose_container_was_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let record = Store::open(&home).await.unwrap();
        let store = record.open_projected().await.unwrap();
        let task_id = Id::new();
        let url = format!("sqlite://{}", home.db_path().display());
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO tasks (
                task_id, group_id, root_message_id, thread_id, owner_id,
                assignee_id, state, active_run_id, claimed_by_id,
                tags_json, needs_json, created, changed_seq
             ) VALUES (?, ?, ?, ?, ?, NULL, 'claimed', ?, ?, '[]', '[]', 0, 1)",
        )
        .bind(task_id.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        settle_board_tasks(&store)
            .await
            .expect("orphan Task with missing container must be skipped cleanly");
        let events = store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 100)
            .await
            .unwrap()
            .events;
        assert!(
            events.is_empty(),
            "settle_board_tasks must not append events for deleted containers"
        );
    }

    #[tokio::test]
    async fn settle_board_tasks_keeps_an_unbound_blocked_task_after_restart() {
        use crate::commands::fixtures::TestSpace;
        let space = TestSpace::open().await;
        let owner = Id::new();
        let group = Id::new();
        let root = Id::new();
        let task = Id::new();
        let by = Author::User(owner);
        space
            .record(
                Id::new(),
                "unbound-blocked-seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        by,
                        serde_json::json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        by,
                        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        by,
                        serde_json::json!({"message": root, "chat": group, "text": "root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        by,
                        serde_json::json!({
                            "task": task,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        by,
                        serde_json::json!({
                            "task": task,
                            "state": "blocked",
                            "by": owner,
                            "reason": "waiting on owner",
                        }),
                    ),
                ],
                serde_json::json!({}),
            )
            .await;
        let before = space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .len();
        settle_board_tasks(space.plane.store.as_ref())
            .await
            .expect("restart settle succeeds");
        let view = space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the Task");
        assert_eq!(view.state, neha::record::TaskState::Blocked);
        assert_eq!(view.active_run, None);
        let after = space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .len();
        assert_eq!(
            after, before,
            "restart must not rewrite an unbound blocked Task"
        );
    }
}

#[cfg(test)]
mod workspace_archive_start_tests {
    use super::*;

    fn s3_storage() -> Storage {
        Storage::S3(crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "test".to_owned(),
            endpoint: "http://127.0.0.1:1".to_owned(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        })
    }

    fn policy(idle_days: u32, enabled: bool) -> crate::config::WorkspaceArchivePolicy {
        crate::config::WorkspaceArchivePolicy { idle_days, enabled }
    }

    #[test]
    fn archive_enabled_start_requires_s3_and_a_supervisor() {
        assert!(validate_workspace_archive_start(policy(0, true), &Storage::Local, false).is_ok());
        assert!(
            validate_workspace_archive_start(policy(7, false), &Storage::Local, false).is_ok(),
            "an always-on deployment disables archiving before validation"
        );
        let error = validate_workspace_archive_start(policy(7, true), &Storage::Local, true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("S3 File store"), "{error}");
        let error = validate_workspace_archive_start(policy(7, true), &s3_storage(), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Worker Supervisor"), "{error}");
        assert!(validate_workspace_archive_start(policy(7, true), &s3_storage(), true).is_ok());
    }

    #[tokio::test]
    async fn archive_ledger_preload_failure_refuses_startup() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let config = crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        );
        let mut options = SpaceServer::storage_options_for_test(
            home,
            Storage::Local,
            crate::config::WorkerPlan::Supervisor(Box::new(config)),
        )
        .unwrap();
        options.fail_archive_preload = true;
        let error = match SpaceServer::open_delegated(options).await {
            Ok(_) => panic!("a failed archive ledger preload must refuse startup"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("record writer is gone"),
            "the startup error names the record failure: {error}"
        );
    }

    #[tokio::test]
    async fn an_in_flight_transfer_blocks_passivation_and_an_idle_space_still_passivates() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let config = crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        );
        let server = SpaceServer::open_with_storage_for_test(
            home,
            Storage::Local,
            crate::config::WorkerPlan::Supervisor(Box::new(config)),
        )
        .await
        .unwrap();
        let runtime = crate::server::test_support::worker_runtime(&server)
            .expect("the Supervisor plan builds a Worker runtime");
        assert!(crate::server::test_support::passivation_due_for_test(
            &server,
            std::time::Duration::ZERO
        ));
        let now = neha::time::Timestamp::now().as_microseconds();
        let computer = neha::id::Id::new();
        runtime.set_workspace_archive_row(neha_record_sql::store::archive::WorkspaceArchiveRow {
            computer_id: computer,
            state: neha_record_sql::store::archive::WorkspaceArchiveState::Archiving,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now,
        });
        assert!(
            !crate::server::test_support::passivation_due_for_test(
                &server,
                std::time::Duration::ZERO
            ),
            "an in-flight archive keeps the Space warm"
        );
        runtime.forget_workspace_archive(computer);
        assert!(
            crate::server::test_support::passivation_due_for_test(
                &server,
                std::time::Duration::ZERO
            ),
            "with no transfer the ordinary idle passivation still applies"
        );
        server.close();
    }

    #[tokio::test]
    async fn passivation_due_allows_attended_waiting_run_and_blocks_due_expiry() {
        use neha_record::clock::Clock as _;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha_record::clock::ManualClock::default());
        clock.pause();
        let running = crate::space::start::start_with_clock(
            home,
            0,
            Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>,
        )
        .await
        .unwrap();
        let server = &running.server;
        let now = clock.now();
        let future =
            neha::time::Timestamp::from_microseconds(now.as_microseconds() + 60_000_000).unwrap();

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let msg = Id::new();
        let attended_run = Id::new();
        let attended_approval = Id::new();
        server
            .store
            .append(neha_record::store::AppendRequest::new(
                Id::new(),
                "passivation:attended-wait".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        serde_json::json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        serde_json::json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        serde_json::json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        serde_json::json!({
                            "chat": chat,
                            "owner": owner,
                            "bot": bot,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        serde_json::json!({
                            "message": msg,
                            "chat": chat,
                            "text": "hello",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": attended_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": attended_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ApprovalRequested,
                        Author::Bot(bot),
                        serde_json::json!({
                            "approval": attended_approval,
                            "run": attended_run,
                            "bot": bot,
                            "computer": computer,
                            "chat": chat,
                            "acting": owner,
                            "action": Id::new(),
                            "index": 0,
                            "step": 1,
                            "call": "call-1",
                            "tool": "run_shell",
                            "arguments": {},
                            "summary": "Wait for user",
                            "reason": "rule",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

        // Attended wait (no expires_at) allows passivation.
        assert!(
            crate::server::test_support::passivation_due_for_test(
                server,
                std::time::Duration::ZERO
            ),
            "an attended Waiting Run must not pin the Space warm"
        );

        // Future unattended wait (expires_at > now) still allows passivation.
        let timed_run = Id::new();
        let timed_approval = Id::new();
        server
            .store
            .append(neha_record::store::AppendRequest::new(
                Id::new(),
                "passivation:timed-wait".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": timed_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": timed_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": msg,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ApprovalRequested,
                        Author::Bot(bot),
                        serde_json::json!({
                            "approval": timed_approval,
                            "run": timed_run,
                            "bot": bot,
                            "computer": computer,
                            "chat": chat,
                            "acting": owner,
                            "action": Id::new(),
                            "index": 0,
                            "step": 1,
                            "call": "call-2",
                            "tool": "run_shell",
                            "arguments": {},
                            "summary": "Wait with deadline",
                            "reason": "rule",
                            "expires_at": future,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        assert!(
            crate::server::test_support::passivation_due_for_test(
                server,
                std::time::Duration::ZERO
            ),
            "an unattended wait with a future deadline allows passivation"
        );

        // Once clock reaches expires_at, passivation must be blocked so the due expiry runs.
        clock.advance(std::time::Duration::from_secs(60));
        assert!(
            !crate::server::test_support::passivation_due_for_test(
                server,
                std::time::Duration::ZERO
            ),
            "a due Waiting Run expiry (expires_at <= now) must block passivation"
        );

        running.shutdown().await;
    }
}

#[cfg(test)]
mod accepted_socket_passivation_tests {
    use super::*;

    #[tokio::test]
    async fn accepted_socket_blocks_passivation_until_dropped() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());
        assert!(server.passivation_due(Duration::ZERO));

        let live = super::AcceptedSocket::enter(Arc::clone(&server));
        assert!(
            !server.passivation_due(Duration::ZERO),
            "an active accepted socket (including voice WebSockets) must block passivation"
        );
        drop(live);
        assert!(
            server.passivation_due(Duration::ZERO),
            "dropping the accepted socket restores passivity"
        );
        server.close();
    }
}

#[cfg(test)]
mod worker_proxy_exempt_tests {
    use super::*;
    use axum::http::header::HeaderName;
    use axum::http::{HeaderMap, HeaderValue, Method, Uri};
    use std::net::{IpAddr, Ipv4Addr};

    #[tokio::test]
    async fn space_server_exempts_worker_channel_paths_from_proxy_trust() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path().join("space")).unwrap();
        let proxy = ProxyConfig::from_env_lookup(DeploymentMode::Local, |key| {
            (key == "NEHA_TRUSTED_PROXIES").then(|| std::ffi::OsString::from("10.0.0.0/8"))
        })
        .unwrap();
        let mut options = SpaceOptions::from_env(home).unwrap();
        options.proxy = proxy;
        let server = SpaceServer::open_with(options).await.unwrap();
        let peer = IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3));
        let forwarded = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("x-forwarded-for"),
            HeaderValue::from_static("203.0.113.7"),
        );

        assert_eq!(
            server.proxy.client_ip(
                peer,
                &Method::GET,
                &Uri::from_static("/api/space"),
                &headers
            ),
            forwarded,
            "ordinary routes use the trusted proxy's X-Forwarded-For header"
        );
        for path in WORKER_PROXY_EXEMPT_PATHS {
            let uri = Uri::from_static(path);
            assert_eq!(
                server.proxy.client_ip(peer, &Method::GET, &uri, &headers),
                peer,
                "worker channel {path} must ignore X-Forwarded-For"
            );
        }
    }
}

#[cfg(test)]
mod worker_space_url_tests {
    use super::*;

    #[test]
    fn env_lookup_reads_and_trims_the_worker_space_url() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let options = SpaceOptions::from_env_lookup(home, |name| {
            (name == "NEHA_BOT_SPACE_URL")
                .then(|| std::ffi::OsString::from(" http://host.docker.internal:8790 "))
        })
        .unwrap();
        assert_eq!(
            options.worker_space_url.as_deref(),
            Some("http://host.docker.internal:8790")
        );

        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let options = SpaceOptions::from_env_lookup(home, |name| {
            (name == "NEHA_BOT_SPACE_URL").then(|| std::ffi::OsString::from("   "))
        })
        .unwrap();
        assert_eq!(options.worker_space_url, None);
    }
}

#[cfg(test)]
mod workday_calendar_start_tests {
    use super::*;

    #[test]
    fn a_start_warns_about_an_unreadable_workday_override_and_continues() {
        use std::sync::{Arc, Mutex};
        use tracing::Subscriber;
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

        #[derive(Clone, Default)]
        struct Fields(Arc<Mutex<Vec<Vec<String>>>>);
        struct Record(Vec<String>);
        impl Visit for Record {
            fn record_str(&mut self, field: &Field, value: &str) {
                self.0.push(format!("{}={value}", field.name()));
            }
            fn record_u64(&mut self, field: &Field, value: u64) {
                self.0.push(format!("{}={value}", field.name()));
            }
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                self.0.push(format!("{}={value:?}", field.name()));
            }
        }
        impl<S: Subscriber> Layer<S> for Fields {
            fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
                let mut record = Record(vec![format!("level={}", event.metadata().level())]);
                event.record(&mut record);
                self.0.lock().unwrap().push(record.0);
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let override_file = directory.path().join("calendars.json");
        std::fs::write(&override_file, r#"{"CN": {"2028": "#).unwrap();

        let fields = Fields::default();
        let subscriber = tracing_subscriber::registry().with(fields.clone());
        let _guard = tracing::subscriber::set_default(subscriber);

        apply_workday_calendar_overrides(Some(override_file.as_os_str()));

        let events = fields.0.lock().unwrap();
        assert!(
            events.iter().any(|record| {
                record.iter().any(|field| field == "level=WARN")
                    && record
                        .iter()
                        .any(|field| field == "event=workday_calendar.override_invalid")
                    && record.iter().any(|field| field.contains("calendars.json"))
            }),
            "the start warns with the override error: {events:?}"
        );
    }

    #[test]
    fn a_valid_override_file_is_parsed_and_a_missing_one_names_its_path() {
        let directory = tempfile::tempdir().unwrap();
        let valid = directory.path().join("valid.json");
        std::fs::write(&valid, r#"{"CN": {"2034": {"holidays": ["2034-01-02"]}}}"#).unwrap();
        let overrides = read_workday_calendar_overrides(&valid).unwrap();
        assert_eq!(overrides.is_workday("CN", 2034, 1, 2), (false, true));
        assert_eq!(overrides.is_workday("CN", 2034, 1, 3), (true, true));

        let missing = directory.path().join("missing-calendars.json");
        let error = read_workday_calendar_overrides(&missing).unwrap_err();
        assert!(error.contains("missing-calendars.json"), "{error}");
    }
}

#[cfg(test)]
mod restart_recovery_tests {
    use super::*;
    use crate::commands::fixtures::TestSpace;
    use neha::record::{ActionStatus, RunOrigin};
    use neha_record::clock::{Clock as _, ManualClock};
    use neha_record::state::RunStatus;

    const T0: i64 = 1_764_112_704_123_456;

    fn ts(micros: i64) -> Timestamp {
        Timestamp::from_microseconds(micros).expect("a valid timestamp")
    }

    fn offset(base: Timestamp, seconds: i64) -> Timestamp {
        ts(base.as_microseconds() + seconds * 1_000_000)
    }

    fn arguments_for(tool: &str) -> serde_json::Value {
        match tool {
            neha::tool::READ_FILE | neha::tool::LIST_FILES | neha::tool::EDIT_FILE => {
                serde_json::json!({"path": "notes.md"})
            }
            neha::tool::WRITE_FILE => {
                serde_json::json!({"path": "notes.md", "content": "x"})
            }
            _ => serde_json::json!({"command": "pwd"}),
        }
    }

    async fn append(
        space: &TestSpace,
        drafts: Vec<EventDraft>,
        at: Timestamp,
    ) -> Vec<neha::record::Event> {
        space
            .plane
            .store
            .append(
                AppendRequest::new(Id::new(), format!("test-seed:{}", Id::new()), drafts)
                    .with_at(at),
            )
            .await
            .expect("the test record appends")
            .events
    }

    struct Fixture {
        space: TestSpace,
        clock: Arc<ManualClock>,
        now: Timestamp,
        owner: Id,
        other: Id,
        bot: Id,
        computer: Id,
        chat: Id,
        root: Id,
    }

    impl Fixture {
        async fn new(computer_kind: &str, shared_group: bool) -> (Self, Option<(Id, Id)>) {
            Self::new_with_runs(computer_kind, shared_group, false).await
        }

        async fn new_live(computer_kind: &str, shared_group: bool) -> (Self, Option<(Id, Id)>) {
            Self::new_with_runs(computer_kind, shared_group, true).await
        }

        async fn new_with_runs(
            computer_kind: &str,
            shared_group: bool,
            live_runs: bool,
        ) -> (Self, Option<(Id, Id)>) {
            let clock = Arc::new(ManualClock::new(ts(T0)));
            let builder = TestSpace::builder().clock(clock.clone());
            let space = if live_runs {
                builder.live_runs().open().await
            } else {
                builder.open().await
            };
            let owner = Id::new();
            let other = Id::new();
            let bot = Id::new();
            let computer = Id::new();
            let chat = Id::new();
            let root = Id::new();
            let mut drafts = vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": computer_kind,
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": root, "chat": chat, "text": "go"}),
                ),
            ];
            let group = if shared_group {
                let group = Id::new();
                let thread_root = Id::new();
                drafts.extend([
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Team"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "user", "id": other},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": thread_root,
                            "chat": group,
                            "text": "thread root",
                        }),
                    ),
                ]);
                Some((group, thread_root))
            } else {
                None
            };
            append(&space, drafts, ts(T0)).await;
            (
                Self {
                    space,
                    clock,
                    now: ts(T0),
                    owner,
                    other,
                    bot,
                    computer,
                    chat,
                    root,
                },
                group,
            )
        }

        async fn new_root(&self, at: Timestamp) -> (Id, Id) {
            let root = Id::new();
            append(
                &self.space,
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(self.owner),
                    json!({"message": root, "chat": self.chat, "text": "go"}),
                )],
                at,
            )
            .await;
            (self.chat, root)
        }

        async fn seed_run(
            &self,
            chat: Id,
            root: Id,
            origin: RunOrigin,
            external_taint: Option<bool>,
            at: Timestamp,
        ) -> Id {
            let run = Id::new();
            let mut queued = json!({
                "run": run,
                "chat": chat,
                "bot": self.bot,
                "command": run,
                "message": root,
                "origin": origin,
                "allow_silent": true,
            });
            if let Some(taint) = external_taint {
                queued["external_taint"] = json!(taint);
            }
            append(
                &self.space,
                vec![
                    EventDraft::new(EventKind::RunQueued, Author::Bot(self.bot), queued)
                        .acting(self.owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": self.bot,
                            "command": run,
                            "message": root,
                        }),
                    )
                    .acting(self.owner),
                ],
                at,
            )
            .await;
            run
        }

        async fn seed_queued_run(&self, chat: Id, root: Id, at: Timestamp) -> Id {
            self.seed_queued_run_for(chat, root, self.bot, self.owner, at)
                .await
        }

        async fn seed_queued_run_for(
            &self,
            chat: Id,
            message: Id,
            bot: Id,
            acting: Id,
            at: Timestamp,
        ) -> Id {
            let run = Id::new();
            append(
                &self.space,
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": run,
                            "message": message,
                            "origin": "user",
                        }),
                    )
                    .acting(acting),
                ],
                at,
            )
            .await;
            run
        }

        async fn seed_message(
            &self,
            chat: Id,
            reply_to: Option<Id>,
            text: &str,
            at: Timestamp,
        ) -> Id {
            let message = Id::new();
            let mut data = json!({
                "message": message,
                "chat": chat,
                "text": text,
            });
            if let Some(root) = reply_to {
                data["reply_to"] = json!(root);
            }
            append(
                &self.space,
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(self.owner),
                    data,
                )],
                at,
            )
            .await;
            message
        }

        async fn seed_group_bot(&self, group: Id, at: Timestamp) -> Id {
            let bot = Id::new();
            let chat = Id::new();
            let computer = Id::new();
            append(
                &self.space,
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(self.owner),
                        json!({
                            "computer": computer,
                            "owner": self.owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(self.owner),
                        json!({
                            "bot": bot,
                            "owner": self.owner,
                            "name": "Second",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(self.owner),
                        json!({"chat": chat, "owner": self.owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(self.owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                ],
                at,
            )
            .await;
            bot
        }

        async fn seed_deferred_wake(
            &self,
            bot: Id,
            chat: Id,
            thread: Option<Id>,
            acting: Id,
            origin_run: Id,
        ) {
            use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

            let now = self.clock.now();
            self.space
                .plane
                .store
                .deferred_wakes()
                .upsert_deferred_wake(DeferredWakeRow {
                    bot_id: bot,
                    chat_id: chat,
                    thread_id: thread,
                    acting_user_id: acting,
                    origin_run_id: origin_run,
                    origin_message_id: Id::new(),
                    origin_automation_id: None,
                    origin_attended: true,
                    externally_tainted: false,
                    reason: "check later".to_owned(),
                    due_at: Some(offset(now, 600)),
                    consecutive_wakes: 0,
                    status: DeferredWakeStatus::Pending,
                    created_at: now,
                    updated_at: now,
                })
                .await
                .unwrap();
        }

        async fn seed_unfinished_shell(
            &self,
            chat: Id,
            root: Id,
            origin: RunOrigin,
            external_taint: Option<bool>,
            at: Timestamp,
        ) -> (Id, Id) {
            let run = self.seed_run(chat, root, origin, external_taint, at).await;
            let action = Id::new();
            self.seed_step(
                run,
                1,
                at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
            (run, action)
        }

        async fn seed_subagent_run(&self, parent: Id, subagent: Id, at: Timestamp) -> Id {
            let run = Id::new();
            append(
                &self.space,
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "chat": self.chat,
                            "bot": self.bot,
                            "command": run,
                            "message": self.root,
                            "origin": "subagent",
                            "allow_silent": true,
                            "subagent": subagent,
                            "subagent_title": "Research",
                            "subagent_parent": parent,
                            "input": "do work",
                        }),
                    )
                    .acting(self.owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "chat": self.chat,
                            "bot": self.bot,
                            "command": run,
                            "message": self.root,
                        }),
                    )
                    .acting(self.owner),
                ],
                at,
            )
            .await;
            run
        }

        async fn seed_automation(&self, trigger: serde_json::Value, at: Timestamp) -> Id {
            let work = Id::new();
            append(
                &self.space,
                vec![
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(self.bot),
                        json!({
                            "work": work,
                            "bot": self.bot,
                            "conversation": self.chat,
                            "creator": self.owner,
                            "name": "Check",
                            "trigger": trigger,
                            "prompt": "check the state",
                            "time_zone": "UTC",
                        }),
                    )
                    .at_version(3)
                    .acting(self.owner),
                ],
                at,
            )
            .await;
            work
        }

        async fn seed_automation_run(
            &self,
            work: Id,
            external_taint: Option<bool>,
            at: Timestamp,
        ) -> Id {
            let (chat, root) = self.new_root(at).await;
            let run = Id::new();
            let mut queued = json!({
                "run": run,
                "chat": chat,
                "bot": self.bot,
                "command": run,
                "message": root,
                "origin": "automation",
                "automation": work,
                "quiet": false,
                "allow_silent": true,
                "automation_scheduled_at": at,
                "automation_manual": false,
                "automation_instruction": "check the state",
                "session_time_zone": "UTC",
            });
            if let Some(taint) = external_taint {
                queued["external_taint"] = json!(taint);
            }
            append(
                &self.space,
                vec![
                    EventDraft::new(EventKind::RunQueued, Author::Bot(self.bot), queued)
                        .acting(self.owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": self.bot,
                            "command": run,
                            "message": root,
                        }),
                    )
                    .acting(self.owner),
                ],
                at,
            )
            .await;
            run
        }

        async fn seed_step(
            &self,
            run: Id,
            step: u32,
            at: Timestamp,
            calls: Vec<(&str, &str)>,
            actions: Vec<ActionSeed<'_>>,
        ) -> Vec<Id> {
            let call_servers: Vec<Option<Id>> = actions.iter().map(|seed| seed.server).collect();
            let mut drafts = vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "step": step,
                        "content": null,
                        "calls": calls.iter().enumerate().map(|(index, (call, tool))| {
                            let mut value = json!({
                                "call": call,
                                "tool": tool,
                                "arguments": arguments_for(tool),
                                "refused": null,
                            });
                            if let Some(Some(server)) = call_servers.get(index) {
                                value["server"] = json!(server);
                            }
                            value
                        }).collect::<Vec<_>>(),
                        "usage": null,
                    }),
                )
                .acting(self.owner),
            ];
            let mut ids = Vec::new();
            for (index, seed) in actions.into_iter().enumerate() {
                let arguments = seed.arguments.unwrap_or_else(|| arguments_for(seed.tool));
                if seed.approved {
                    let approval = Id::new();
                    let call = calls[index].0;
                    drafts.push(
                        EventDraft::new(
                            EventKind::ApprovalRequested,
                            Author::Bot(self.bot),
                            json!({
                                "approval": approval,
                                "run": run,
                                "bot": self.bot,
                                "computer": self.computer,
                                "chat": self.chat,
                                "acting": self.owner,
                                "action": seed.action,
                                "index": index,
                                "step": step,
                                "call": call,
                                "tool": seed.tool,
                                "arguments": arguments,
                                "summary": format!("{}: check", seed.tool),
                                "reason": "rule",
                                "rule": null,
                                "lasting_scope": null,
                                "cautions": [],
                            }),
                        )
                        .acting(self.owner),
                    );
                    drafts.push(
                        EventDraft::new(
                            EventKind::ApprovalDecided,
                            Author::User(self.owner),
                            json!({
                                "approval": approval,
                                "run": run,
                                "allow": true,
                                "lasting": false,
                                "user": self.owner,
                            }),
                        )
                        .acting(self.owner),
                    );
                }
                let mut started = json!({
                    "run": run,
                    "step": step,
                    "action": seed.action,
                    "tool": seed.tool,
                    "arguments": arguments,
                });
                if let Some(server) = seed.server {
                    started["server"] = json!(server);
                }
                drafts.push(
                    EventDraft::new(EventKind::ActionStarted, Author::Bot(self.bot), started)
                        .acting(self.owner),
                );
                if let Some(status) = seed.finished {
                    drafts.push(
                        EventDraft::new(
                            EventKind::ActionFinished,
                            Author::Bot(self.bot),
                            json!({
                                "run": run,
                                "step": step,
                                "action": seed.action,
                                "tool": seed.tool,
                                "server": seed.server,
                                "status": status,
                                "output": "done",
                                "truncated": false,
                                "omitted_bytes": 0,
                                "error": seed.error,
                            }),
                        )
                        .acting(self.owner),
                    );
                }
                ids.push(seed.action);
            }
            append(&self.space, drafts, at).await;
            ids
        }

        async fn seed_closed_step(
            &self,
            run: Id,
            step: u32,
            at: Timestamp,
            tool: &str,
            marker: &str,
        ) {
            let call = format!("closed-call-{step}");
            let action = Id::new();
            append(
                &self.space,
                vec![
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "step": step,
                            "content": null,
                            "calls": [{
                                "call": call,
                                "tool": tool,
                                "arguments": arguments_for(tool),
                                "refused": null,
                            }],
                            "usage": null,
                        }),
                    )
                    .acting(self.owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "step": step,
                            "action": action,
                            "tool": tool,
                            "arguments": arguments_for(tool),
                        }),
                    )
                    .acting(self.owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "step": step,
                            "action": action,
                            "tool": tool,
                            "status": "unknown",
                            "output": "closed body",
                            "truncated": false,
                            "omitted_bytes": 0,
                            "error": marker,
                        }),
                    )
                    .acting(self.owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "step": step,
                            "tool_calls": 1,
                        }),
                    )
                    .acting(self.owner),
                ],
                at,
            )
            .await;
        }

        async fn recover(&self) {
            recover_interrupted(&self.space.plane).await.unwrap();
        }

        async fn seed_group(&self, shared: bool, at: Timestamp) -> (Id, Id) {
            let group = Id::new();
            let root = Id::new();
            let mut drafts = vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(self.owner),
                    json!({"group": group, "owner": self.owner, "name": "Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(self.owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": self.bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(self.owner),
                    json!({"message": root, "chat": group, "text": "thread root"}),
                ),
            ];
            if shared {
                drafts.push(EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(self.owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "user", "id": self.other},
                        "role": "post",
                    }),
                ));
            }
            append(&self.space, drafts, at).await;
            (group, root)
        }

        async fn seed_finished_run(&self, chat: Id, root: Id, status: &str, at: Timestamp) -> Id {
            let run = Id::new();
            append(
                &self.space,
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": self.bot,
                            "command": run,
                            "message": root,
                            "origin": "user",
                        }),
                    )
                    .acting(self.owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": self.bot,
                            "command": run,
                            "message": root,
                        }),
                    )
                    .acting(self.owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "status": status,
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(self.owner),
                ],
                at,
            )
            .await;
            run
        }

        async fn action(&self, run: Id, action: Id) -> neha_record::state::ActionView {
            self.run(run)
                .await
                .actions
                .iter()
                .find(|candidate| candidate.id == action)
                .cloned()
                .expect("the seeded action")
        }

        async fn run(&self, run: Id) -> neha_record::state::RunView {
            if let Some(view) = self
                .space
                .plane
                .state
                .read()
                .unwrap()
                .runs
                .get(&run)
                .cloned()
            {
                return view;
            }
            self.space
                .plane
                .store
                .reader()
                .run_by_id(run)
                .await
                .unwrap()
                .expect("the seeded run")
        }
    }

    struct ActionSeed<'a> {
        tool: &'a str,
        action: Id,
        finished: Option<ActionStatus>,
        error: Option<&'a str>,
        server: Option<Id>,
        arguments: Option<serde_json::Value>,
        approved: bool,
    }

    impl<'a> ActionSeed<'a> {
        fn unfinished(tool: &'a str) -> Self {
            Self {
                tool,
                action: Id::new(),
                finished: None,
                error: None,
                server: None,
                arguments: None,
                approved: false,
            }
        }

        fn finished(tool: &'a str, status: ActionStatus) -> Self {
            Self {
                finished: Some(status),
                ..Self::unfinished(tool)
            }
        }
    }

    #[tokio::test]
    async fn tier2_shell_closes_atomically_and_skips_remaining_calls() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        let action = Id::new();
        let ids = fixture
            .seed_step(
                run,
                1,
                fixture.now,
                vec![
                    ("call-0", neha::tool::SHELL),
                    ("call-1", neha::tool::READ_FILE),
                ],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        assert_eq!(ids, vec![action]);
        fixture.recover().await;

        let view = fixture.run(run).await;
        assert_eq!(view.status, RunStatus::Running);
        assert!(
            fixture
                .space
                .plane
                .state
                .read()
                .unwrap()
                .is_recovering(&view)
        );
        assert!(
            fixture
                .space
                .plane
                .state
                .read()
                .unwrap()
                .is_startup_recovered(run)
        );
        let closed = fixture.action(run, action).await;
        assert!(closed.finished);
        assert_eq!(closed.status, ActionStatus::Unknown);
        assert_eq!(closed.error.as_deref(), Some(RESTART_UNKNOWN_TIER2_MARKER));
        assert!(closed.output.contains("Required recovery protocol:"));
        assert_eq!(view.steps.len(), 1);
        assert_eq!(view.steps[0].index, 1);
        assert_eq!(view.steps[0].tool_calls, 2);
        assert_eq!(view.steps[0].skipped.len(), 1);
        assert_eq!(view.steps[0].skipped[0].call, "call-1");
        assert_eq!(view.steps[0].skipped[0].index, Some(1));
        assert_eq!(
            view.steps[0].skipped[0].text,
            neha_bot::run::RESTART_SKIPPED_CALL_TEXT
        );

        // Both closure events belong to one append (one command).
        let events = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events;
        let run_text = run.to_string();
        let closure_events: Vec<&neha::record::Event> = events
            .iter()
            .filter(|event| {
                event.data.get("run").and_then(|value| value.as_str()) == Some(run_text.as_str())
            })
            .collect();
        let action_finished = closure_events
            .iter()
            .find(|event| {
                event.kind == EventKind::ActionFinished && event.data["action"] == json!(action)
            })
            .expect("the closure ActionFinished");
        let run_step = closure_events
            .iter()
            .find(|event| event.kind == EventKind::RunStep)
            .expect("the closure RunStep");
        assert_eq!(
            action_finished.command, run_step.command,
            "ActionFinished and RunStep commit atomically in one append"
        );
        assert_eq!(
            fixture
                .space
                .plane
                .store
                .reader()
                .recent_restart_recovery_boot_count(offset(fixture.now, -600))
                .await
                .unwrap(),
            1,
            "one boot that closes one Run counts once"
        );
        // A crash after the closure and before the pump took over must not
        // close or append anything a second time.
        fixture.recover().await;
        let after = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events;
        assert_eq!(
            events.len(),
            after.len(),
            "a second recovery pass over a closed step appends nothing"
        );
        let again = fixture.action(run, action).await;
        assert_eq!(again.status, ActionStatus::Unknown);
        assert_eq!(again.error.as_deref(), Some(RESTART_UNKNOWN_TIER2_MARKER));
    }

    #[tokio::test]
    async fn tier1_read_file_closes_even_after_a_long_outage_and_with_external_taint() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let old = offset(fixture.now, -3600);
        let run = fixture
            .seed_run(fixture.chat, fixture.root, RunOrigin::User, Some(true), old)
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                1,
                old,
                vec![("call-0", neha::tool::READ_FILE)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::READ_FILE)
                }],
            )
            .await;
        fixture.recover().await;
        let closed = fixture.action(run, action).await;
        assert!(closed.finished);
        assert_eq!(closed.status, ActionStatus::Unknown);
        assert_eq!(closed.error.as_deref(), Some(RESTART_UNKNOWN_TIER1_MARKER));
        assert!(closed.output.contains("read-only action was running"));
        assert!(closed.output.contains("Downtime: ~60 min."));
        let view = fixture.run(run).await;
        assert!(
            fixture
                .space
                .plane
                .state
                .read()
                .unwrap()
                .is_recovering(&view)
        );
    }

    #[tokio::test]
    async fn hard_gates_pause_shell_and_leave_cancelled_runs_alone() {
        // An explicit Approval record on the action.
        let (fixture, _) = Fixture::new("hosted", false).await;
        let approved_run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        let approved_action = Id::new();
        fixture
            .seed_step(
                approved_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: approved_action,
                    approved: true,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        // A high-risk tool.
        let (chat2, root2) = fixture.new_root(fixture.now).await;
        let high_risk_run = fixture
            .seed_run(chat2, root2, RunOrigin::User, None, fixture.now)
            .await;
        let high_risk_action = Id::new();
        fixture
            .seed_step(
                high_risk_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SCREEN_ACT)],
                vec![ActionSeed {
                    action: high_risk_action,
                    ..ActionSeed::unfinished(neha::tool::SCREEN_ACT)
                }],
            )
            .await;
        // An external MCP action (server present).
        let (chat3, root3) = fixture.new_root(fixture.now).await;
        let mcp_run = fixture
            .seed_run(chat3, root3, RunOrigin::User, None, fixture.now)
            .await;
        let mcp_action = Id::new();
        fixture
            .seed_step(
                mcp_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: mcp_action,
                    server: Some(Id::new()),
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        // A User-cancelled Run is terminal and never recovered.
        let (chat4, root4) = fixture.new_root(fixture.now).await;
        let cancelled_run = fixture
            .seed_run(chat4, root4, RunOrigin::User, None, fixture.now)
            .await;
        let cancelled_action = Id::new();
        fixture
            .seed_step(
                cancelled_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: cancelled_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": cancelled_run,
                        "status": "cancelled",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(fixture.owner),
            ],
            fixture.now,
        )
        .await;

        fixture.recover().await;
        for (run, action) in [
            (approved_run, approved_action),
            (high_risk_run, high_risk_action),
            (mcp_run, mcp_action),
        ] {
            let view = fixture.run(run).await;
            assert_eq!(view.status, RunStatus::Failed, "run {run} pauses");
            assert!(
                view.error
                    .as_deref()
                    .is_some_and(|error| error.contains("never returned")),
                "{:?}",
                view.error
            );
            let action = fixture.action(run, action).await;
            assert!(
                !action
                    .error
                    .as_deref()
                    .is_some_and(|error| error.starts_with("[Service restarted")),
                "a Tier 3 action is not closed by restart recovery"
            );
        }
        let cancelled = fixture.run(cancelled_run).await;
        assert_eq!(cancelled.status, RunStatus::Cancelled);
        assert_eq!(
            fixture.action(cancelled_run, cancelled_action).await.error,
            None,
            "a cancelled Run is skipped entirely"
        );
    }

    #[tokio::test]
    async fn external_taint_blocks_mutating_but_not_read_only_actions() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let tainted_run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                Some(true),
                fixture.now,
            )
            .await;
        let tainted_action = Id::new();
        fixture
            .seed_step(
                tainted_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: tainted_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let (chat2, root2) = fixture.new_root(fixture.now).await;
        let read_run = fixture
            .seed_run(chat2, root2, RunOrigin::User, Some(true), fixture.now)
            .await;
        let read_action = Id::new();
        fixture
            .seed_step(
                read_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::READ_FILE)],
                vec![ActionSeed {
                    action: read_action,
                    ..ActionSeed::unfinished(neha::tool::READ_FILE)
                }],
            )
            .await;
        fixture.recover().await;
        assert_eq!(fixture.run(tainted_run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(tainted_run, tainted_action).await.error,
            None,
            "a tainted mutating action pauses"
        );
        assert_eq!(fixture.run(read_run).await.status, RunStatus::Running);
        assert_eq!(
            fixture.action(read_run, read_action).await.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER1_MARKER),
            "a read-only action continues"
        );
    }

    #[tokio::test]
    async fn budgets_cap_tier2_at_one_and_total_at_two() {
        let (fixture, _) = Fixture::new("hosted", false).await;

        // Tier 2 already used once: another Tier 2 action pauses.
        let run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        fixture
            .seed_closed_step(
                run,
                1,
                fixture.now,
                neha::tool::SHELL,
                RESTART_UNKNOWN_TIER2_MARKER,
            )
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                2,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;

        // One Tier 1 closed action plus a second Tier 1 action still fits.
        let (chat2, root2) = fixture.new_root(fixture.now).await;
        let read_run = fixture
            .seed_run(chat2, root2, RunOrigin::User, None, fixture.now)
            .await;
        fixture
            .seed_closed_step(
                read_run,
                1,
                fixture.now,
                neha::tool::READ_FILE,
                RESTART_UNKNOWN_TIER1_MARKER,
            )
            .await;
        let read_action = Id::new();
        fixture
            .seed_step(
                read_run,
                2,
                fixture.now,
                vec![("call-0", neha::tool::READ_FILE)],
                vec![ActionSeed {
                    action: read_action,
                    ..ActionSeed::unfinished(neha::tool::READ_FILE)
                }],
            )
            .await;

        // Two closed actions exhaust the total budget.
        let (chat3, root3) = fixture.new_root(fixture.now).await;
        let full_run = fixture
            .seed_run(chat3, root3, RunOrigin::User, None, fixture.now)
            .await;
        fixture
            .seed_closed_step(
                full_run,
                1,
                fixture.now,
                neha::tool::READ_FILE,
                RESTART_UNKNOWN_TIER1_MARKER,
            )
            .await;
        fixture
            .seed_closed_step(
                full_run,
                2,
                fixture.now,
                neha::tool::SHELL,
                RESTART_UNKNOWN_TIER2_MARKER,
            )
            .await;
        let full_action = Id::new();
        fixture
            .seed_step(
                full_run,
                3,
                fixture.now,
                vec![("call-0", neha::tool::READ_FILE)],
                vec![ActionSeed {
                    action: full_action,
                    ..ActionSeed::unfinished(neha::tool::READ_FILE)
                }],
            )
            .await;

        fixture.recover().await;
        assert_eq!(fixture.run(run).await.status, RunStatus::Failed);
        assert_eq!(fixture.action(run, action).await.error, None);
        assert_eq!(fixture.run(read_run).await.status, RunStatus::Running);
        assert_eq!(
            fixture.action(read_run, read_action).await.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER1_MARKER)
        );
        assert_eq!(fixture.run(full_run).await.status, RunStatus::Failed);
        assert_eq!(fixture.action(full_run, full_action).await.error, None);
    }

    #[test]
    fn restart_downtime_minutes_rounds_and_requires_more_than_a_minute() {
        let base = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let at = |seconds: i64| {
            Timestamp::from_microseconds(base.as_microseconds() + seconds * 1_000_000).unwrap()
        };
        assert_eq!(restart_downtime_minutes(at(60), base), None);
        assert_eq!(restart_downtime_minutes(at(61), base), Some(1));
        assert_eq!(restart_downtime_minutes(at(89), base), Some(1));
        assert_eq!(restart_downtime_minutes(at(90), base), Some(2));
    }

    #[tokio::test]
    async fn freshness_window_and_downtime_hint_follow_origin_and_tool() {
        let (fixture, _) = Fixture::new("hosted", false).await;

        // User shell 16 minutes old: stale, pauses.
        let stale_at = offset(fixture.now, -16 * 60);
        let stale_run = fixture
            .seed_run(fixture.chat, fixture.root, RunOrigin::User, None, stale_at)
            .await;
        let stale_action = Id::new();
        fixture
            .seed_step(
                stale_run,
                1,
                stale_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: stale_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;

        // BoardTask shell 16 minutes old: still inside its 30 minute window.
        let (chat2, root2) = fixture.new_root(stale_at).await;
        let board_run = fixture
            .seed_run(chat2, root2, RunOrigin::BoardTask, None, stale_at)
            .await;
        let board_action = Id::new();
        fixture
            .seed_step(
                board_run,
                1,
                stale_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: board_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;

        // BoardTask shell 31 minutes old: past its 30 minute window, pauses.
        let board_stale_at = offset(fixture.now, -31 * 60);
        let (chat4, root4) = fixture.new_root(board_stale_at).await;
        let board_stale_run = fixture
            .seed_run(chat4, root4, RunOrigin::BoardTask, None, board_stale_at)
            .await;
        let board_stale_action = Id::new();
        fixture
            .seed_step(
                board_stale_run,
                1,
                board_stale_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: board_stale_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;

        // process_start 5 minutes old: closes with the dedicated hint and downtime.
        let five_at = offset(fixture.now, -5 * 60);
        let (chat3, root3) = fixture.new_root(five_at).await;
        let process_run = fixture
            .seed_run(chat3, root3, RunOrigin::User, None, five_at)
            .await;
        let process_action = Id::new();
        fixture
            .seed_step(
                process_run,
                1,
                five_at,
                vec![("call-0", neha::tool::PROCESS_START)],
                vec![ActionSeed {
                    action: process_action,
                    ..ActionSeed::unfinished(neha::tool::PROCESS_START)
                }],
            )
            .await;

        fixture.recover().await;
        let stale_view = fixture.run(stale_run).await;
        assert_eq!(stale_view.status, RunStatus::Failed);
        assert_eq!(
            stale_view.error.as_deref(),
            Some("the Space stopped before the run finished: the service was offline for a while")
        );
        assert_eq!(
            stale_view.error_code.as_deref(),
            Some("interrupted"),
            "{:?}",
            stale_view.error_code
        );
        assert_eq!(fixture.action(stale_run, stale_action).await.error, None);

        assert_eq!(fixture.run(board_run).await.status, RunStatus::Running);
        let board_closed = fixture.action(board_run, board_action).await;
        assert_eq!(
            board_closed.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER2_MARKER)
        );
        assert!(board_closed.output.contains("Downtime: ~16 min."));
        let board_stale_view = fixture.run(board_stale_run).await;
        assert_eq!(board_stale_view.status, RunStatus::Failed);
        assert_eq!(
            board_stale_view.error.as_deref(),
            Some("the Space stopped before the run finished: the service was offline for a while")
        );
        assert_eq!(
            board_stale_view.error_code.as_deref(),
            Some("interrupted"),
            "{:?}",
            board_stale_view.error_code
        );
        assert_eq!(
            fixture
                .action(board_stale_run, board_stale_action)
                .await
                .error,
            None
        );

        assert_eq!(fixture.run(process_run).await.status, RunStatus::Running);
        let process_closed = fixture.action(process_run, process_action).await;
        assert!(process_closed.output.contains(
            "This was a `process_start` call: call `process_list` first to check whether the process is already running before starting a duplicate."
        ));
        assert!(process_closed.output.contains("Downtime: ~5 min."));
    }

    #[tokio::test]
    async fn restart_storm_counts_boots_not_runs_and_still_allows_tier1() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let mut boot1_runs = Vec::new();
        for _ in 0..5 {
            let (chat, root) = fixture.new_root(fixture.now).await;
            let run = fixture
                .seed_run(chat, root, RunOrigin::User, None, fixture.now)
                .await;
            let action = Id::new();
            fixture
                .seed_step(
                    run,
                    1,
                    fixture.now,
                    vec![("call-0", neha::tool::SHELL)],
                    vec![ActionSeed {
                        action,
                        ..ActionSeed::unfinished(neha::tool::SHELL)
                    }],
                )
                .await;
            boot1_runs.push((run, action));
        }
        fixture.recover().await;
        for (run, action) in &boot1_runs {
            assert_eq!(fixture.run(*run).await.status, RunStatus::Running);
            assert_eq!(
                fixture.action(*run, *action).await.error.as_deref(),
                Some(RESTART_UNKNOWN_TIER2_MARKER)
            );
        }
        let reader = fixture.space.plane.store.reader();
        let since = offset(fixture.now, -600);
        assert_eq!(
            reader
                .recent_restart_recovery_boot_count(since)
                .await
                .unwrap(),
            1,
            "five Runs closed by one boot count as one restart"
        );

        // Second boot: Tier 2 still allowed (now two historical boots).
        fixture.clock.advance(Duration::from_secs(1));
        let at2 = fixture.clock.now();
        let (chat2, root2) = fixture.new_root(at2).await;
        let run2 = fixture
            .seed_run(chat2, root2, RunOrigin::User, None, at2)
            .await;
        let action2 = Id::new();
        fixture
            .seed_step(
                run2,
                1,
                at2,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: action2,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        fixture.recover().await;
        assert_eq!(fixture.run(run2).await.status, RunStatus::Running);
        assert_eq!(
            reader
                .recent_restart_recovery_boot_count(since)
                .await
                .unwrap(),
            2
        );

        // Third boot in ten minutes: Tier 2 pauses, Tier 1 still closes.
        fixture.clock.advance(Duration::from_secs(1));
        let at3 = fixture.clock.now();
        let (chat3, root3) = fixture.new_root(at3).await;
        let run3 = fixture
            .seed_run(chat3, root3, RunOrigin::User, None, at3)
            .await;
        let action3 = Id::new();
        fixture
            .seed_step(
                run3,
                1,
                at3,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: action3,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let (chat4, root4) = fixture.new_root(at3).await;
        let run4 = fixture
            .seed_run(chat4, root4, RunOrigin::User, None, at3)
            .await;
        let action4 = Id::new();
        fixture
            .seed_step(
                run4,
                1,
                at3,
                vec![("call-0", neha::tool::READ_FILE)],
                vec![ActionSeed {
                    action: action4,
                    ..ActionSeed::unfinished(neha::tool::READ_FILE)
                }],
            )
            .await;
        fixture.recover().await;
        let storm_view = fixture.run(run3).await;
        assert_eq!(storm_view.status, RunStatus::Failed);
        assert_eq!(
            storm_view.error.as_deref(),
            Some(
                "the Space stopped before the run finished: the service restarted several times in a row"
            )
        );
        assert_eq!(
            storm_view.error_code.as_deref(),
            Some("interrupted"),
            "{:?}",
            storm_view.error_code
        );
        assert_eq!(fixture.action(run3, action3).await.error, None);
        assert_eq!(fixture.run(run4).await.status, RunStatus::Running);
        assert_eq!(
            fixture.action(run4, action4).await.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER1_MARKER)
        );

        fixture.clock.advance(Duration::from_secs(11 * 60));
        let later_since = offset(fixture.clock.now(), -600);
        assert_eq!(
            reader
                .recent_restart_recovery_boot_count(later_since)
                .await
                .unwrap(),
            0,
            "boots older than ten minutes no longer count"
        );
    }

    #[tokio::test]
    async fn restart_storm_pause_settles_the_lanes_queued_backlog_before_wake_all_deps() {
        let (fixture, _) = Fixture::new_live("hosted", false).await;
        for _ in 0..2 {
            let (chat, root) = fixture.new_root(fixture.clock.now()).await;
            let (run, action) = fixture
                .seed_unfinished_shell(chat, root, RunOrigin::User, None, fixture.clock.now())
                .await;
            fixture.recover().await;
            assert_eq!(fixture.run(run).await.status, RunStatus::Running);
            assert_eq!(
                fixture.action(run, action).await.error.as_deref(),
                Some(RESTART_UNKNOWN_TIER2_MARKER)
            );
            fixture.clock.advance(Duration::from_secs(1));
        }

        let at = fixture.clock.now();
        let (group, root) = fixture.seed_group(true, at).await;
        let thread_message = fixture.seed_message(group, Some(root), "thread", at).await;
        let other_root = fixture.seed_message(group, None, "other thread", at).await;
        let (run, _action) = fixture
            .seed_unfinished_shell(group, thread_message, RunOrigin::User, None, at)
            .await;
        let queued = fixture
            .seed_queued_run_for(group, thread_message, fixture.bot, fixture.owner, at)
            .await;
        let other_thread_queued = fixture
            .seed_queued_run_for(group, other_root, fixture.bot, fixture.owner, at)
            .await;
        let other_bot = fixture.seed_group_bot(group, at).await;
        let other_bot_queued = fixture
            .seed_queued_run_for(group, thread_message, other_bot, fixture.owner, at)
            .await;
        fixture
            .seed_deferred_wake(fixture.bot, group, Some(root), fixture.owner, run)
            .await;
        fixture
            .seed_deferred_wake(fixture.bot, group, None, fixture.owner, other_thread_queued)
            .await;
        fixture
            .seed_deferred_wake(
                other_bot,
                group,
                Some(root),
                fixture.owner,
                other_bot_queued,
            )
            .await;
        fixture.recover().await;

        let failed = fixture.run(run).await;
        assert_eq!(failed.status, RunStatus::Failed);
        assert_eq!(
            failed.error.as_deref(),
            Some(crate::channel::copy::RESTART_STORM_PAUSE_FAILURE)
        );
        assert_eq!(
            fixture.run(queued).await.status,
            RunStatus::Cancelled,
            "the paused lane's queued backlog ends instead of auto-starting"
        );
        assert_eq!(
            fixture.run(other_thread_queued).await.status,
            RunStatus::Queued,
            "another Thread of the same Chat keeps its queued Run"
        );
        assert_eq!(
            fixture.run(other_bot_queued).await.status,
            RunStatus::Queued,
            "another Bot in the same Thread keeps its queued Run"
        );
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert!(
                !state.runs.contains_key(&queued),
                "the paused lane's cancelled Run leaves Hot state"
            );
            assert_eq!(state.runs[&other_thread_queued].status, RunStatus::Queued);
            assert_eq!(state.runs[&other_bot_queued].status, RunStatus::Queued);
        }
        let wakes = fixture.space.plane.store.deferred_wakes();
        assert!(
            wakes
                .deferred_wake(fixture.bot, group, Some(root))
                .await
                .unwrap()
                .is_none(),
            "the paused lane's pending deferred wake is cancelled with its backlog"
        );
        assert_eq!(
            wakes
                .deferred_wake(fixture.bot, group, None)
                .await
                .unwrap()
                .expect("another Thread keeps its deferred wake")
                .status,
            neha_record::store::deferred_wake::DeferredWakeStatus::Pending
        );
        assert_eq!(
            wakes
                .deferred_wake(other_bot, group, Some(root))
                .await
                .unwrap()
                .expect("another Bot keeps its deferred wake")
                .status,
            neha_record::store::deferred_wake::DeferredWakeStatus::Pending
        );
        fixture.space.plane.runs.wake_all_deps(fixture.space.deps());
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            fixture.run(queued).await.status,
            RunStatus::Cancelled,
            "wake_all_deps must not pull the paused lane's queued Run up"
        );
        let events = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events;
        assert!(
            !events.iter().any(|event| {
                event.kind == EventKind::RunStarted && event.data["run"] == json!(queued)
            }),
            "the queued Run behind a storm-paused Run never starts"
        );
    }

    #[tokio::test]
    async fn single_unrecoverable_run_failure_leaves_the_lanes_queued_backlog_queued() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let (chat, root) = fixture.new_root(fixture.now).await;
        let run = fixture
            .seed_run(chat, root, RunOrigin::User, None, fixture.now)
            .await;
        let action = Id::new();
        let server = Id::new();
        fixture
            .seed_step(
                run,
                1,
                fixture.now,
                vec![("call-0", "mcp_search")],
                vec![ActionSeed {
                    action,
                    tool: "mcp_search",
                    server: Some(server),
                    ..ActionSeed::unfinished("mcp_search")
                }],
            )
            .await;
        let queued = fixture.seed_queued_run(chat, root, fixture.now).await;
        fixture.recover().await;

        let failed = fixture.run(run).await;
        assert_eq!(failed.status, RunStatus::Failed);
        assert_eq!(failed.error_code.as_deref(), Some("interrupted"));
        assert_eq!(
            fixture.run(queued).await.status,
            RunStatus::Queued,
            "a single unrecoverable Run leaves the user's queued backlog queued"
        );
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert_eq!(state.runs[&queued].status, RunStatus::Queued);
        }
        let events = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events;
        assert!(
            !events.iter().any(|event| {
                event.kind == EventKind::RunFinished && event.data["run"] == json!(queued)
            }),
            "the non-pause recovery failure writes no end for the queued Run"
        );
    }

    #[tokio::test]
    async fn storm_fuse_does_not_mask_taint_or_bot_handoff_sources() {
        let (fixture, group) = Fixture::new("hosted", true).await;
        let (group, _) = group.expect("a shared group");
        let mut at = fixture.now;
        for _ in 0..2 {
            let (chat, root) = fixture.new_root(at).await;
            let (run, action) = fixture
                .seed_unfinished_shell(chat, root, RunOrigin::User, None, at)
                .await;
            fixture.recover().await;
            assert_eq!(fixture.run(run).await.status, RunStatus::Running);
            assert_eq!(
                fixture.action(run, action).await.error.as_deref(),
                Some(RESTART_UNKNOWN_TIER2_MARKER)
            );
            fixture.clock.advance(Duration::from_secs(1));
            at = fixture.clock.now();
        }

        // Third boot: the storm fuse is active, but taint and a Bot-authored
        // handoff source still fail through their own Tier 3 guards.
        // Seed the clean fuse control first so the later dirty Runs in the
        // same Chat do not become its prior trace history.
        let (fuse_chat, fuse_root) = fixture.new_root(at).await;
        let (fuse_run, fuse_action) = fixture
            .seed_unfinished_shell(fuse_chat, fuse_root, RunOrigin::User, None, at)
            .await;
        let (taint_chat, taint_root) = fixture.new_root(at).await;
        let (taint_run, taint_action) = fixture
            .seed_unfinished_shell(taint_chat, taint_root, RunOrigin::User, Some(true), at)
            .await;
        let handoff_message = Id::new();
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "message": handoff_message,
                        "chat": group,
                        "text": "please take over",
                    }),
                )
                .acting(fixture.owner),
            ],
            at,
        )
        .await;
        let (handoff_run, handoff_action) = fixture
            .seed_unfinished_shell(group, handoff_message, RunOrigin::User, None, at)
            .await;
        fixture.recover().await;

        for (name, run, action) in [
            ("tainted", taint_run, taint_action),
            ("handoff", handoff_run, handoff_action),
        ] {
            let view = fixture.run(run).await;
            assert_eq!(view.status, RunStatus::Failed, "{name}");
            let error = view.error.unwrap_or_default();
            assert!(
                !error.contains(RESTART_STORM_PAUSE_REASON),
                "{name}: {error}"
            );
            assert!(
                !error.contains(RESTART_STALE_PAUSE_REASON),
                "{name}: {error}"
            );
            assert!(error.contains("never returned"), "{name}: {error}");
            assert_eq!(fixture.action(run, action).await.error, None, "{name}");
        }
        let fuse_view = fixture.run(fuse_run).await;
        assert_eq!(fuse_view.status, RunStatus::Failed);
        assert_eq!(
            fuse_view.error.as_deref(),
            Some(crate::channel::copy::RESTART_STORM_PAUSE_FAILURE)
        );
        assert_eq!(fuse_view.error_code.as_deref(), Some("interrupted"));
        assert_eq!(fixture.action(fuse_run, fuse_action).await.error, None);
    }

    #[tokio::test]
    async fn stale_outage_does_not_mask_the_shared_group_guard() {
        let (fixture, group) = Fixture::new("hosted", true).await;
        let (group, root) = group.expect("a shared group");
        let stale_at = offset(fixture.now, -20 * 60);
        let (run, action) = fixture
            .seed_unfinished_shell(group, root, RunOrigin::User, None, stale_at)
            .await;
        let newer_run = fixture
            .seed_finished_run(group, root, "succeeded", offset(stale_at, 30))
            .await;

        fixture.recover().await;
        assert_eq!(fixture.run(newer_run).await.status, RunStatus::Succeeded);
        let view = fixture.run(run).await;
        assert_eq!(view.status, RunStatus::Failed);
        let error = view.error.unwrap_or_default();
        assert!(!error.contains(RESTART_STALE_PAUSE_REASON), "{error}");
        assert!(!error.contains(RESTART_STORM_PAUSE_REASON), "{error}");
        assert!(error.contains("never returned"), "{error}");
        assert_eq!(fixture.action(run, action).await.error, None);
    }

    #[tokio::test]
    async fn shared_group_guard_degrades_on_new_human_message_or_successful_run() {
        let (fixture, group) = Fixture::new("hosted", true).await;
        let (group, root) = group.expect("a shared group");
        let run_at = offset(fixture.now, -120);

        // Quiet shared thread: Tier 2 still closes.
        let quiet_run = fixture
            .seed_run(group, root, RunOrigin::User, None, run_at)
            .await;
        let quiet_action = Id::new();
        fixture
            .seed_step(
                quiet_run,
                1,
                run_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: quiet_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;

        // A newer human Message in the same thread after the run's last event.
        let (group2, root2) = {
            let group = Id::new();
            let root = Id::new();
            append(
                &fixture.space,
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(fixture.owner),
                        json!({"group": group, "owner": fixture.owner, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(fixture.owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": fixture.bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(fixture.owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "user", "id": fixture.other},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(fixture.owner),
                        json!({"message": root, "chat": group, "text": "root"}),
                    ),
                ],
                run_at,
            )
            .await;
            (group, root)
        };
        let human_run = fixture
            .seed_run(group2, root2, RunOrigin::User, None, run_at)
            .await;
        let human_action = Id::new();
        fixture
            .seed_step(
                human_run,
                1,
                run_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: human_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        append(
            &fixture.space,
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(fixture.other),
                json!({
                    "message": Id::new(),
                    "chat": group2,
                    "reply_to": root2,
                    "text": "new human message",
                }),
            )],
            offset(run_at, 30),
        )
        .await;

        // A newer successful top-level Run in the same thread.
        let group3 = Id::new();
        let root3 = Id::new();
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(fixture.owner),
                    json!({"group": group3, "owner": fixture.owner, "name": "Ops 3"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(fixture.owner),
                    json!({
                        "group": group3,
                        "principal": {"kind": "bot", "id": fixture.bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(fixture.owner),
                    json!({
                        "group": group3,
                        "principal": {"kind": "user", "id": fixture.other},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(fixture.owner),
                    json!({"message": root3, "chat": group3, "text": "root"}),
                ),
            ],
            run_at,
        )
        .await;
        let success_run = fixture
            .seed_run(group3, root3, RunOrigin::User, None, run_at)
            .await;
        let success_action = Id::new();
        fixture
            .seed_step(
                success_run,
                1,
                run_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: success_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let newer_run = Id::new();
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": newer_run,
                        "chat": group3,
                        "bot": fixture.bot,
                        "command": newer_run,
                        "message": root3,
                        "origin": "user",
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": newer_run,
                        "chat": group3,
                        "bot": fixture.bot,
                        "command": newer_run,
                        "message": root3,
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": newer_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(fixture.owner),
            ],
            offset(run_at, 30),
        )
        .await;

        fixture.recover().await;
        assert_eq!(fixture.run(quiet_run).await.status, RunStatus::Running);
        assert_eq!(
            fixture
                .action(quiet_run, quiet_action)
                .await
                .error
                .as_deref(),
            Some(RESTART_UNKNOWN_TIER2_MARKER)
        );
        assert_eq!(fixture.run(human_run).await.status, RunStatus::Failed);
        assert_eq!(fixture.action(human_run, human_action).await.error, None);
        assert_eq!(fixture.run(success_run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(success_run, success_action).await.error,
            None
        );
    }

    #[tokio::test]
    async fn subagent_closure_is_silent_and_budget_independent() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let parent = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        fixture
            .seed_closed_step(
                parent,
                1,
                fixture.now,
                neha::tool::READ_FILE,
                RESTART_UNKNOWN_TIER1_MARKER,
            )
            .await;
        fixture
            .seed_closed_step(
                parent,
                2,
                fixture.now,
                neha::tool::SHELL,
                RESTART_UNKNOWN_TIER2_MARKER,
            )
            .await;
        let subagent = Id::new();
        let child = fixture
            .seed_subagent_run(parent, subagent, fixture.now)
            .await;
        let child_action = Id::new();
        fixture
            .seed_step(
                child,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: child_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let before = fixture
            .space
            .plane
            .store
            .reader()
            .messages_after(fixture.chat, None, Seq::ZERO, None)
            .await
            .unwrap()
            .len();
        fixture.recover().await;
        let child_view = fixture.run(child).await;
        assert_eq!(child_view.status, RunStatus::Running);
        assert!(
            fixture
                .space
                .plane
                .state
                .read()
                .unwrap()
                .is_recovering(&child_view)
        );
        let closed = fixture.action(child, child_action).await;
        assert_eq!(
            closed.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER2_MARKER),
            "the Subagent gets its own budget"
        );
        let after = fixture
            .space
            .plane
            .store
            .reader()
            .messages_after(fixture.chat, None, Seq::ZERO, None)
            .await
            .unwrap()
            .len();
        assert_eq!(before, after, "a Subagent closure adds no chat Message");
    }

    #[tokio::test]
    async fn an_unfinished_action_before_another_action_is_not_closed() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        let unfinished = Id::new();
        let later = Id::new();
        fixture
            .seed_step(
                run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL), ("call-1", neha::tool::SHELL)],
                vec![
                    ActionSeed {
                        action: unfinished,
                        ..ActionSeed::unfinished(neha::tool::SHELL)
                    },
                    ActionSeed {
                        action: later,
                        ..ActionSeed::finished(neha::tool::SHELL, ActionStatus::Succeeded)
                    },
                ],
            )
            .await;
        fixture.recover().await;
        assert_eq!(fixture.run(run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(run, unfinished).await.error,
            None,
            "a misaligned step is not closed"
        );
        assert_eq!(
            fixture
                .space
                .plane
                .store
                .reader()
                .recent_restart_recovery_boot_count(offset(fixture.now, -600))
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn home_write_file_stays_on_the_disk_verification_path() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::WRITE_FILE)],
                vec![ActionSeed {
                    action,
                    arguments: Some(json!({"path": "notes.md", "content": "x"})),
                    ..ActionSeed::unfinished(neha::tool::WRITE_FILE)
                }],
            )
            .await;
        fixture.recover().await;
        let view = fixture.run(run).await;
        assert_eq!(view.status, RunStatus::Running);
        assert!(
            fixture
                .space
                .plane
                .state
                .read()
                .unwrap()
                .is_recovering(&view)
        );
        assert!(
            !fixture.action(run, action).await.finished,
            "the verifiable write stays for the existing disk check"
        );
    }

    #[tokio::test]
    async fn automation_source_allows_a_clean_schedule_but_pauses_a_webhook() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let schedule = fixture
            .seed_automation(
                json!({"kind": "schedule", "every_seconds": 300}),
                fixture.now,
            )
            .await;
        let schedule_run = fixture
            .seed_automation_run(schedule, None, fixture.now)
            .await;
        let schedule_action = Id::new();
        fixture
            .seed_step(
                schedule_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: schedule_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let webhook = fixture
            .seed_automation(
                json!({"kind": "webhook", "auth_mode": "bearer"}),
                fixture.now,
            )
            .await;
        let webhook_run = fixture
            .seed_automation_run(webhook, None, fixture.now)
            .await;
        let webhook_action = Id::new();
        fixture
            .seed_step(
                webhook_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: webhook_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let watcher = fixture
            .seed_automation(
                json!({"kind": "watch", "command": "true", "every_seconds": 300}),
                fixture.now,
            )
            .await;
        let watcher_run = fixture
            .seed_automation_run(watcher, None, fixture.now)
            .await;
        let watcher_action = Id::new();
        fixture
            .seed_step(
                watcher_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: watcher_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        let foreign = fixture
            .seed_automation(
                json!({"kind": "schedule", "every_seconds": 300}),
                fixture.now,
            )
            .await;
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::AutomationUpdated,
                    Author::Bot(fixture.bot),
                    json!({"work": foreign, "prompt": "changed by another User"}),
                )
                .acting(fixture.other),
            ],
            fixture.now,
        )
        .await;
        let foreign_run = fixture
            .seed_automation_run(foreign, None, fixture.now)
            .await;
        let foreign_action = Id::new();
        fixture
            .seed_step(
                foreign_run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action: foreign_action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        fixture.recover().await;
        assert_eq!(fixture.run(schedule_run).await.status, RunStatus::Running);
        assert_eq!(
            fixture
                .action(schedule_run, schedule_action)
                .await
                .error
                .as_deref(),
            Some(RESTART_UNKNOWN_TIER2_MARKER),
            "a clean owner Schedule continues at Tier 2"
        );
        assert_eq!(fixture.run(webhook_run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(webhook_run, webhook_action).await.error,
            None,
            "a Webhook Automation write pauses at Tier 3"
        );
        assert_eq!(fixture.run(watcher_run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(watcher_run, watcher_action).await.error,
            None,
            "a Watcher Automation write pauses at Tier 3"
        );
        assert_eq!(fixture.run(foreign_run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(foreign_run, foreign_action).await.error,
            None,
            "a Schedule whose prompt another User changed pauses at Tier 3"
        );
    }
    #[tokio::test]
    async fn a_closed_management_action_is_not_rescanned_after_a_second_restart() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        let action = Id::new();
        let arguments = json!({"name": "Second"});
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": null,
                        "calls": [{
                            "call": "call-0",
                            "tool": neha_loop::tools::SPACE_CREATE_BOT,
                            "arguments": arguments,
                            "refused": null,
                        }],
                        "usage": null,
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": action,
                        "tool": neha_loop::tools::SPACE_CREATE_BOT,
                        "arguments": arguments,
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": action,
                        "tool": neha_loop::tools::SPACE_CREATE_BOT,
                        "status": "unknown",
                        "output": "closed body",
                        "truncated": false,
                        "omitted_bytes": 0,
                        "error": RESTART_UNKNOWN_TIER2_MARKER,
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "tool_calls": 1,
                        "skipped": [],
                    }),
                )
                .acting(fixture.owner),
            ],
            fixture.now,
        )
        .await;
        // Seed the receipt the old code would have consumed on a second
        // restart, overwriting the already-closed management action.
        let Ok(neha_loop::tools::Call::Space(neha_loop::tools::SpaceCall::SpaceManagement(call))) =
            neha_loop::tools::parse(neha_loop::tools::SPACE_CREATE_BOT, &arguments.to_string())
        else {
            panic!("space_create_bot parses as a Space management call");
        };
        let expected = neha_bot::run::management_call::tool_fingerprint(&call);
        let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
        fixture
            .space
            .plane
            .store
            .record_command_result(command, expected, fixture.owner, json!({"ok": true}))
            .await
            .unwrap();
        let before = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .len();
        fixture.recover().await;
        fixture.recover().await;
        let closed = fixture.action(run, action).await;
        assert!(closed.finished);
        assert_eq!(closed.status, ActionStatus::Unknown);
        assert_eq!(closed.error.as_deref(), Some(RESTART_UNKNOWN_TIER2_MARKER));
        let after = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .len();
        assert_eq!(
            before, after,
            "a finished management action is never rescanned or overwritten"
        );
    }

    #[tokio::test]
    async fn shared_group_guard_sees_an_earlier_success_before_a_later_failed_run() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run_at = offset(fixture.now, -120);
        let (group, root) = fixture.seed_group(true, run_at).await;
        let run = fixture
            .seed_run(group, root, RunOrigin::User, None, run_at)
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                1,
                run_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        fixture
            .seed_finished_run(group, root, "succeeded", offset(run_at, 30))
            .await;
        fixture
            .seed_finished_run(group, root, "failed", offset(run_at, 40))
            .await;
        fixture.recover().await;
        assert_eq!(fixture.run(run).await.status, RunStatus::Failed);
        assert_eq!(
            fixture.action(run, action).await.error,
            None,
            "a middle successful Run in the shared Thread blocks Tier 2"
        );
    }

    #[tokio::test]
    async fn solo_group_newer_success_does_not_pause_the_restart_guard() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run_at = offset(fixture.now, -120);
        let (group, root) = fixture.seed_group(false, run_at).await;
        let run = fixture
            .seed_run(group, root, RunOrigin::User, None, run_at)
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                1,
                run_at,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        fixture
            .seed_finished_run(group, root, "succeeded", offset(run_at, 30))
            .await;
        fixture.recover().await;
        assert_eq!(fixture.run(run).await.status, RunStatus::Running);
        assert_eq!(
            fixture.action(run, action).await.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER2_MARKER),
            "a solo group is not a shared-container guard target"
        );
    }

    #[tokio::test]
    async fn bot_handoff_source_pauses_at_tier3() {
        let (fixture, group) = Fixture::new("hosted", true).await;
        let (group, _thread_root) = group.expect("a shared group");
        // A Bot-to-Bot handoff queues a User-origin Run anchored to a Message
        // the source Bot wrote; that Message does not attend the target Run.
        let handoff_message = Id::new();
        append(
            &fixture.space,
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "message": handoff_message,
                        "chat": group,
                        "text": "please take over",
                    }),
                )
                .acting(fixture.owner),
            ],
            fixture.now,
        )
        .await;
        let run = fixture
            .seed_run(group, handoff_message, RunOrigin::User, None, fixture.now)
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        {
            let state = fixture.space.plane.state.read().unwrap();
            let view = state.runs.get(&run).expect("the handed-off Run");
            assert!(!state.attended(view));
            assert!(!view.origin_attended);
        }
        fixture.recover().await;
        let view = fixture.run(run).await;
        assert_eq!(view.status, RunStatus::Failed);
        assert!(
            view.error
                .as_deref()
                .is_some_and(|error| error.contains("never returned")),
            "{:?}",
            view.error
        );
        assert_eq!(
            fixture.action(run, action).await.error,
            None,
            "a Bot-handoff source does not pass the Tier 2 source guard"
        );
    }

    #[tokio::test]
    async fn an_old_attended_snapshot_without_origin_attended_still_continues() {
        let (fixture, _) = Fixture::new("hosted", false).await;
        let run = fixture
            .seed_run(
                fixture.chat,
                fixture.root,
                RunOrigin::User,
                None,
                fixture.now,
            )
            .await;
        let action = Id::new();
        fixture
            .seed_step(
                run,
                1,
                fixture.now,
                vec![("call-0", neha::tool::SHELL)],
                vec![ActionSeed {
                    action,
                    ..ActionSeed::unfinished(neha::tool::SHELL)
                }],
            )
            .await;
        {
            let mut state = fixture.space.plane.state.write().unwrap();
            assert!(state.attended_runs.contains(&run));
            state
                .runs
                .get_mut(&run)
                .expect("the seeded Run")
                .origin_attended = false;
        }
        fixture.recover().await;
        assert_eq!(fixture.run(run).await.status, RunStatus::Running);
        assert_eq!(
            fixture.action(run, action).await.error.as_deref(),
            Some(RESTART_UNKNOWN_TIER2_MARKER),
            "the attended set still allows an old snapshot without origin_attended"
        );
    }
}

#[cfg(test)]
mod client_directory_tests {
    use super::*;

    fn write_ui(ui: &Path) {
        std::fs::create_dir_all(ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
    }

    fn protected_paths(entries: &[(&str, &Path)]) -> Vec<PathBuf> {
        protected_ui_paths_from_lookup(|name| {
            entries
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_os_str().to_os_string())
        })
    }

    #[tokio::test]
    async fn a_ui_root_overlapping_the_configuration_directory_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let space = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");

        // The UI root contains the configuration directory.
        write_ui(dir.path());
        let error = validate_client_paths(Some(dir.path()), space.path(), Some(&config), &[])
            .await
            .expect_err("a UI root holding the configuration directory is refused");
        assert!(
            matches!(&error, ServerError::UiOverlapsConfiguration(path) if path.as_path() == dir.path()),
            "the wrong refusal: {error:?}"
        );

        // The UI root is inside or equal to the configuration directory.
        for (case, equals) in [("inside", false), ("equal", true)] {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("config");
            let ui = if equals {
                config.clone()
            } else {
                config.join("ui")
            };
            write_ui(&ui);
            let home = dir.path().join("space");
            std::fs::create_dir_all(&home).unwrap();
            let error = validate_client_paths(Some(&ui), &home, Some(&config), &[])
                .await
                .expect_err("a UI root inside the configuration directory is refused");
            assert!(
                matches!(&error, ServerError::UiOverlapsConfiguration(path) if path == &ui),
                "the wrong refusal for {case}: {error:?}"
            );
        }

        // An independent UI root and a start without a configuration directory both succeed.
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let ui = dir.path().join("ui");
        write_ui(&ui);
        let home = dir.path().join("space");
        std::fs::create_dir_all(&home).unwrap();
        validate_client_paths(Some(&ui), &home, Some(&config), &[])
            .await
            .expect("an independent UI root does not overlap the configuration directory");
        validate_client_paths(Some(&ui), &home, None, &[])
            .await
            .expect("a start without a configuration directory has nothing to overlap");
    }

    #[tokio::test]
    async fn a_credential_or_computer_home_named_in_the_environment_is_hidden_from_the_ui() {
        let root = tempfile::tempdir().unwrap();
        let credential = root.path().join("cred_dir/credential.json");
        let protected = protected_paths(&[("NEHA_CREDENTIAL", credential.as_path())]);
        let ui_containing_cred = root.path().join("cred_dir");
        let ui_inside_cred = root.path().join("cred_dir/ui");
        for (case, ui) in [
            ("containing", &ui_containing_cred),
            ("enclosed", &ui_inside_cred),
        ] {
            write_ui(ui);
            let home = root.path().join(format!("home_{case}"));
            std::fs::create_dir_all(&home).unwrap();
            let error = validate_client_paths(Some(ui), &home, None, &protected)
                .await
                .expect_err("a credential overlap is refused");
            assert!(
                matches!(&error, ServerError::UiOverlapsConfiguration(path) if path == ui),
                "the wrong refusal for {case}: {error:?}"
            );
        }
        let ui_independent = root.path().join("independent/ui");
        write_ui(&ui_independent);
        let home = root.path().join("home_independent");
        std::fs::create_dir_all(&home).unwrap();
        validate_client_paths(Some(&ui_independent), &home, None, &protected)
            .await
            .expect("an independent UI root starts");

        let root = tempfile::tempdir().unwrap();
        let machine = root.path().join("wrap/machine");
        let protected = protected_paths(&[("NEHA_COMPUTER_HOME", machine.as_path())]);
        let ui_containing_machine = root.path().join("wrap");
        let ui_inside_machine = root.path().join("wrap/machine/ui");
        for (case, ui) in [
            ("containing", &ui_containing_machine),
            ("inside", &ui_inside_machine),
        ] {
            write_ui(ui);
            let home = root.path().join(format!("home_{case}"));
            std::fs::create_dir_all(&home).unwrap();
            let error = validate_client_paths(Some(ui), &home, None, &protected)
                .await
                .expect_err("a computer-home overlap is refused");
            assert!(
                matches!(&error, ServerError::UiOverlapsConfiguration(path) if path == ui),
                "the wrong refusal for {case}: {error:?}"
            );
        }
        let ui_independent = root.path().join("independent/ui");
        write_ui(&ui_independent);
        let home = root.path().join("home_independent");
        std::fs::create_dir_all(&home).unwrap();
        validate_client_paths(Some(&ui_independent), &home, None, &protected)
            .await
            .expect("an independent UI root starts");
    }
}
