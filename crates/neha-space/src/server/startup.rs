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
use serde_json::json;
use subtle::ConstantTimeEq as _;
use tokio::sync::OwnedSemaphorePermit;

use crate::catalog::{CatalogCache, CatalogStore};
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
use neha_bot::run::{RecoveryPlan, RunDeps, RunQueue, known_usage};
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

    /// Subscribes to the channel outbound loop's flush-and-stop signal.
    pub(crate) fn subscribe_channel_stopping(&self) -> broadcast::Receiver<()> {
        self.channel_stopping.subscribe()
    }

    /// Asks the channel outbound loop to flush its buffered cards and stop.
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

    /// Waits for the outbound loop's flush, bounded so stop never hangs.
    pub(crate) async fn wait_for_outbound_flush(&self, timeout: Duration) {
        if *self.outbound_flushed.borrow() {
            return;
        }
        let mut receiver = self.outbound_flushed.subscribe();
        let _ = tokio::time::timeout(timeout, async {
            while !*receiver.borrow() {
                if receiver.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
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
    // Any credential file (`NEHA_CREDENTIAL`) or daemon machine configuration
    // directory (`NEHA_COMPUTER_HOME`) configured at startup is hidden from
    // static UI serving so an unauthenticated caller can never read it.
    for protected in &server.protected_ui_paths {
        let resolved = resolve_path(protected)
            .await
            .map_err(|_| ServerError::Ui(dir.clone()))?;
        if root.starts_with(&resolved) || resolved.starts_with(&root) {
            return Err(ServerError::UiOverlapsConfiguration(dir.clone()));
        }
        // If a symlinked credential file resolved into another directory,
        // protect its resolved parent directory too.
        if tokio::fs::metadata(&resolved)
            .await
            .is_ok_and(|metadata| metadata.is_file())
            && let Some(parent) = resolved.parent()
            && (root.starts_with(parent) || parent.starts_with(&root))
        {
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
            action.status == neha::record::ActionStatus::Unknown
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

/// Finishes runs the previous Space run left working.
///
/// A one-shot run is answered or failed; it is never silently dropped. The
/// Bot says the work was interrupted and the command that started the run
/// receives that failure as its result. This runs after the Space owns its
/// port and before it serves, so a start that cannot listen writes nothing.
async fn recover_interrupted(plane: &CommandPlane) -> Result<(), StoreError> {
    let store = plane.store.as_ref();
    let state = &plane.state;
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
    let interrupted: Vec<neha_record::state::RunView> = {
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
                .mark_recovered(run.id);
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
        let allowed_origins = commands::runs::link_allowed_origins(plane);
        #[cfg(test)]
        let plan = neha_bot::run::prepare_recovery_snapshot(
            store,
            state,
            &run,
            &commands::McpCatalog::default(),
            &std::collections::HashMap::new(),
            &allowed_origins,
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
                    state.mark_recovered(run.id);
                }
                resumed += 1;
            }
            Err(reason) => {
                fail_interrupted(store, state, &run, &reason).await?;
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
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    reason: &str,
) -> Result<(), StoreError> {
    let message = run.subagent.is_none().then(Id::new);
    let text = format!("I could not continue after the interruption: {reason}.");
    let error = format!("the Space stopped before the run finished: {reason}");
    let usage = known_usage(state, run.id);
    let automation = state.read().ok().and_then(|state| state.automation_of(run));
    // A new end records its external level explicitly; a cold or missing
    // answer fails closed to external.
    let external_taint = state
        .read()
        .ok()
        .and_then(|state| neha_bot::run::auto_review::known_run_external_tainted(&state, run))
        .unwrap_or(true);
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
        run.tainted,
        Some(external_taint),
        false,
    ));
    let request = AppendRequest::new(Id::new(), format!("recover:{}", run.id), drafts);
    store.append(request).await?;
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
    async fn a_graceful_stop_waits_for_the_channel_outbound_flush() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let server = Arc::new(
            SpaceServer::open_with(SpaceOptions::from_env(home).unwrap())
                .await
                .unwrap(),
        );
        server.begin_outbound_flush();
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
