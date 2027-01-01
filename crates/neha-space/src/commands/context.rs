//! The handles one command handler reads and writes through, grouped by capability.
//!
//! Dispatch borrows a domain environment from [`CommandContext`]. It owns
//! [`Core`], the capability bundles and the values the caller sets through
//! [`CommandContext::builder`]. Handlers receive only the borrowed services.
//!
//! A handler that needs a lock across its check and its write takes it from
//! [`LentLocks`] ([`LentLocks::management`], [`LentLocks::library`]).
//! A caller that already holds the lock moves the hold into the context
//! beforehand, so the handler borrows a hold that exists instead of trusting a
//! boolean that claims one does.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha_bot::expiry::Expiry;
use neha_bot::ports::BotHost;
use neha_bot::run::{RunDeps, RunQueue};
use neha_model_client::ModelClient;
use neha_record::billing::QuotaReservations;
use neha_record::state::StateRef;
use neha_record_sql::store::ProjectedStore;
use neha_ssh::SshPool;
use tokio::sync::broadcast;

use crate::assist_llm::{Assist, AssistDeps};
use crate::catalog::CatalogStore;
use crate::commands::attention::DigestCache;
use crate::commands::bot_ports::{ReviewSource, SpaceProcessManagers};
use crate::commands::bot_temp_chat_link::TempChatGuard;
use crate::commands::file_quota::FileQuota;
use crate::commands::mcp_discovery::McpToolsCache;
use crate::commands::next_prompt::NextPromptCache;
use crate::commands::plane::{CommandPlane, member_active};
use crate::commands::suggestions::SuggestionCache;
use crate::compute_meter::ComputeMeter;
use crate::computer::HostedBackend;
use crate::computer_link::ComputerLinks;
use crate::computer_updates::ComputerUpdates;
use crate::config::{DeploymentMode, SpaceConfig};
use crate::error::ApiError;
use crate::identity::{Identity, PairingAttempts};
use crate::local::LocalSandboxRoot;
use crate::oauth::OAuthClient;
use crate::package_index::PackageIndexCache;
use crate::presence::Presence;
use crate::screens::Screens;
use crate::seam::{
    DelegatedModels, DeploymentFlags, DeploymentPlugins, SessionAuthority, SpaceDirectory,
};
use crate::workers::WorkerRuntime;
use neha_blob::blobs::Blobs;
use neha_bot::automation::AutomationControl;
use neha_record::locks::{LockGuard, Locks};

use super::PendingSignIn;

pub(super) mod env;

/// The record, projection, locks, configuration, and identity every handler
/// reads through, with the Run queue and clock its writes wake and expire.
#[derive(Clone)]
pub(crate) struct Core<'a> {
    /// The record.
    pub store: &'a ProjectedStore,
    /// The in-process projection.
    pub state: StateRef<'a>,
    /// The command-plane locks, in the one global order.
    pub locks: &'a Locks,
    /// The configuration values this running Space uses.
    pub config: &'a SpaceConfig,
    /// Accounts, device tokens, and pairings.
    pub identity: &'a Identity,
    /// The run queue a change to a Bot's authority admits through.
    pub runs: &'a RunQueue,
    /// The clock and limit for unattended waiting requests.
    pub expiry: Expiry,
    /// The deployment topology this Space runs under.
    pub deployment: DeploymentMode,
    /// The immutable identifier of this Space.
    pub space_id: &'a str,
    /// Automation limits and serialized firing decisions.
    pub automation: &'a AutomationControl,
    /// Broadcast channel notifying the wakeup loop and clients of deferred-wake changes.
    pub deferred_wake_changes: &'a broadcast::Sender<(Id, Option<Id>)>,
}

/// The File bytes a Chat upload reads and writes, and the Space quota they
/// count against.
#[derive(Clone, Copy)]
pub(crate) struct Files<'a> {
    /// The File store.
    pub blobs: &'a Blobs,
    /// The per-Space File byte quota and its in-flight reservations.
    pub quota: &'a Arc<FileQuota>,
}

/// The credentials a handler reads: the Provider keys, and the browser
/// sign-ins and OAuth client that add one.
#[derive(Clone, Copy)]
pub(crate) struct Secrets<'a> {
    /// The Provider keys.
    pub provider_keys: &'a crate::secrets::Secrets,
    /// The browser sign-ins the Space is waiting on, by sign-in.
    pub signins: &'a tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    /// The OAuth client that plans and finishes a browser sign-in.
    pub oauth: &'a OAuthClient,
}

/// The Computers a handler reaches: live channels, SSH, Hosted backends, the
/// screens clients watch, and the update distributor.
#[derive(Clone)]
pub(crate) struct Computers<'a> {
    /// The live Computer channels.
    pub links: &'a ComputerLinks,
    /// The Space's SSH connections, one per SSH Computer.
    pub ssh: &'a SshPool,
    /// Process-local state shared by this Space's commands and Run pumps.
    pub runtime: &'a crate::state::SharedRuntime,
    /// The Worker manager, when this Space runs managed Desktops. It stays an
    /// `Arc` because usage meters hand out weak billing notifiers to it.
    pub worker: Option<&'a Arc<WorkerRuntime>>,
    /// Bills worker-backed Hosted Computer sessions, when this Space runs Workers.
    pub compute_meter: Option<&'a Arc<ComputeMeter>>,
    /// The screens clients are watching.
    pub screens: &'a Screens,
    /// Where this Space runs Hosted Computers.
    pub hosted: HostedBackend,
    /// The path root for a process-local Hosted Computer sandbox; absent for a
    /// Worker-backed or containerized Space.
    pub local_hosted: Option<&'a LocalSandboxRoot>,
    /// The process sessions this Space runs itself, for a Hosted Computer.
    pub processes: Arc<neha_bot::process_sessions::ProcessSessions>,
    /// Concrete in-process process managers, keyed by Computer.
    pub local_process_managers: &'a SpaceProcessManagers,
    /// The Space's pairing attempts.
    pub pairings: &'a tokio::sync::Mutex<PairingAttempts>,
    /// The Space's Computer update distributor, when this Space can serve
    /// releases to its Local Computers; `None` in a Space without a
    /// distribution source, so every remote update refuses with a reason.
    pub updates: Option<&'a Arc<ComputerUpdates>>,
}

/// The MCP servers, plugins, and Models catalog a handler reads, with the
/// Deployment seams whose settings stand in for the Space's own.
#[derive(Clone, Copy)]
pub(crate) struct Plugins<'a> {
    /// Successful MCP tool listings, shared by every command connection.
    pub mcp_tools: &'a McpToolsCache,
    /// The models.dev catalog and its cache.
    pub catalog: &'a CatalogStore,
    /// The package indexes this Space has read, with when.
    pub indexes: &'a PackageIndexCache,
    /// The Control Plane's Deployment plugin settings seam, when this Space
    /// runs under a Hosting process.
    pub deployment: Option<&'a Arc<dyn DeploymentPlugins>>,
    /// The Deployment's feature flag seam, when this Space runs under Hosting.
    pub flags: Option<&'a Arc<dyn DeploymentFlags>>,
}

impl Plugins<'_> {
    pub(crate) fn ruleset(self, config: &SpaceConfig) -> Arc<neha::flags::FlagRuleSet> {
        crate::seam::effective_flag_ruleset(self.flags, config)
    }

    pub(crate) async fn snapshot(
        &self,
        config: &SpaceConfig,
    ) -> Result<crate::seam::DeploymentPluginSnapshot, ApiError> {
        crate::seam::deployment_plugin_snapshot(self.deployment, config).await
    }
}

/// The Model access a handler bills: the shared Model client every
/// Space-served call goes through, and the Deployment-hosted Models and Space
/// credit accounting, when a Control Plane hosts them.
#[derive(Clone, Copy)]
pub(crate) struct Billing<'a> {
    /// The shared Model client, so Space-served web tools call the same
    /// adapter and outbound policy as Model requests.
    pub client: &'a ModelClient,
    /// Deployment hosted Models and Space credit accounting.
    pub models: Option<&'a Arc<dyn DelegatedModels>>,
}

impl<'a> Billing<'a> {
    pub(crate) fn delegated_models(
        self,
        space_id: &str,
    ) -> Option<(Id, &'a Arc<dyn DelegatedModels>)> {
        Some((space_id.parse().ok()?, self.models?))
    }
}

/// The ways a command reaches clients outside its own response: external chat
/// channels, live presence, the event stream, and temporary Bot chat links.
#[derive(Clone, Copy)]
pub(crate) struct Delivery<'a> {
    /// The Space's external chat connections, when this command runs in a
    /// Space server (tests and fixtures may not build the channel state).
    pub channels: Option<&'a crate::channel::Channels>,
    /// Live desktop leases and session time zones.
    pub presence: &'a Presence,
    /// The live event stream a command may broadcast on.
    pub events: &'a broadcast::Sender<Arc<neha::record::Event>>,
    /// Process-local message cap and per-IP rate limiter for 24-hour temporary
    /// Bot chat links.
    pub temp_chat: &'a TempChatGuard,
}

/// The Control Plane seams a delegated Space answers to.
#[derive(Clone, Copy)]
pub(crate) struct Deployment<'a> {
    /// The Control Plane authority every Space uses.
    pub authority: &'a dyn SessionAuthority,
    /// This Space's Control Plane directory seam.
    pub directory: &'a dyn SpaceDirectory,
}

impl Deployment<'_> {
    /// Verify delegated membership against the live deployment authority.
    pub(crate) async fn member_active(
        &self,
        core: &Core<'_>,
        account: Id,
    ) -> Result<bool, ApiError> {
        member_active(core.identity, self.authority, core.space_id, account).await
    }
}

/// The lightweight read-only LLM assist a command may run, with the caches
/// its callers keep for the replies they validated.
#[derive(Clone, Copy)]
pub(crate) struct LlmAssist<'a> {
    /// The shared lightweight read-only LLM helper.
    pub assist: &'a Assist,
    /// The command layer's in-memory cache of validated empty-Chat suggestions.
    pub suggestions: &'a SuggestionCache,
    /// The command layer's in-memory cache of validated digest summaries.
    pub digests: &'a DigestCache,
    /// The command layer's in-memory cache of validated next-message suggestions.
    pub next_prompt: &'a NextPromptCache,
}

/// A command-plane lock a handler holds across its check and its write.
///
/// A caller that already holds the lock — a management tool serving a handler
/// under the lock it took — moves that hold into the context, and the handler
/// borrows it (`Lent`) instead of taking the lock a second time. Every other
/// caller acquires it here (`Taken`). The lock leaves with the guard in both
/// arms, so a handler can never claim a hold that does not exist.
pub(crate) enum HeldLock<'c, 'l> {
    /// The hold the caller moved into the context, which still owns it.
    Lent { _held: &'c LockGuard<'l> },
    /// The hold this call acquired.
    Taken { _held: LockGuard<'c> },
}

/// The management lock a handler holds across its authority check and append.
pub(crate) type ManagementGuard<'c, 'l> = HeldLock<'c, 'l>;

/// The library lock a handler holds across its check and append.
pub(crate) type LibraryGuard<'c, 'l> = HeldLock<'c, 'l>;

/// Locks a nested management write can borrow instead of acquiring twice.
/// The borrow ends with the call; the original guard stays with its caller.
#[derive(Clone, Copy)]
pub(crate) struct LentLocks<'c, 'a> {
    locks: &'a Locks,
    management: Option<&'c LockGuard<'a>>,
    library: Option<&'c LockGuard<'a>>,
}

impl<'c, 'a> LentLocks<'c, 'a> {
    /// The management lock a handler holds across its authority check and
    /// append.
    ///
    /// A hold the caller moved into the context is borrowed; otherwise the
    /// lock is acquired here and released with the guard.
    pub(crate) async fn management(self) -> ManagementGuard<'c, 'a> {
        match self.management {
            Some(held) => ManagementGuard::Lent { _held: held },
            None => ManagementGuard::Taken {
                _held: self.locks.management().await,
            },
        }
    }

    /// The library lock a handler holds across its check and append.
    ///
    /// A hold the caller moved into the context is borrowed; otherwise the
    /// lock is acquired here and released with the guard.
    pub(crate) async fn library(self) -> LibraryGuard<'c, 'a> {
        match self.library {
            Some(held) => LibraryGuard::Lent { _held: held },
            None => LibraryGuard::Taken {
                _held: self.locks.library().await,
            },
        }
    }
}

/// The Space connections one command handler reads and writes through.
pub struct CommandContext<'a> {
    core: Core<'a>,
    files: Files<'a>,
    secrets: Secrets<'a>,
    computers: Computers<'a>,
    plugins: Plugins<'a>,
    billing: Billing<'a>,
    delivery: Delivery<'a>,
    deployment: Deployment<'a>,
    assist: LlmAssist<'a>,
    /// Per-Space in-memory tracker for active in-flight Model call reservations.
    reservations: &'a Arc<QuotaReservations>,
    /// Per-Space in-memory flag for deferred Deployment usage debits.
    unsynced_deployment: &'a Arc<neha_record::billing::UnsyncedDeploymentFlag>,
    /// The Bot host port a handler lends to a Bot-facing seam: the plane this
    /// context was built from, seen only through that port.
    bot_host: &'a dyn BotHost,
    /// The WebSocket connection this command arrived on.
    connection: Id,
    /// The origin the browser client uses to reach this Space.
    browser_origin: String,
    /// The external HTTPS origin the deployment serves this Space on, when
    /// one is configured.
    external_origin: Option<String>,
    /// The pump handles a reset wakes once its mark is gone; only the HTTP
    /// server's context carries them.
    run_wake: Option<Arc<RunDeps>>,
    // Declared before `management` so a context that holds both releases the
    // library first: the order every writer takes them in reverse.
    library: Option<LockGuard<'a>>,
    management: Option<LockGuard<'a>>,
}

impl<'a> Core<'a> {
    /// Returns the Space's effective limits with the hot concurrency overrides
    /// and Operator ceilings applied.
    pub(crate) fn effective_limits(&self) -> neha::config::LimitsConfig {
        match self.state.read() {
            Ok(state) => neha_bot::concurrency::effective_limits(
                &state,
                &self.config.limits,
                &self.config.ceilings,
            ),
            Err(_) => self.config.limits.with_resolved_concurrency(
                self.config
                    .limits
                    .resolve_concurrency(None, &self.config.ceilings),
            ),
        }
    }

    /// The effective per-Bot Main-lane run limit.
    pub(crate) fn effective_max_concurrent_runs_per_bot(&self) -> u32 {
        self.effective_limits().max_concurrent_runs_per_bot
    }
}

impl<'a> CommandContext<'a> {
    /// Starts building the context one command uses for `connection` from the
    /// handles `plane` owns.
    pub(crate) fn builder(plane: &'a CommandPlane, connection: Id) -> CommandContextBuilder<'a> {
        CommandContextBuilder {
            context: Self::from_plane(plane, connection),
        }
    }

    fn from_plane(plane: &'a CommandPlane, connection: Id) -> Self {
        Self {
            core: Core {
                store: &plane.store,
                state: &plane.state,
                locks: &plane.locks,
                config: &plane.config,
                identity: &plane.identity,
                runs: &plane.runs,
                expiry: plane.expiry.clone(),
                deployment: plane.deployment,
                space_id: &plane.space_id,
                automation: &plane.automation,
                deferred_wake_changes: &plane.deferred_wake_changes,
            },
            files: Files {
                blobs: &plane.blobs,
                quota: &plane.file_quota,
            },
            secrets: Secrets {
                provider_keys: &plane.secrets,
                signins: &plane.signins,
                oauth: &plane.oauth,
            },
            computers: Computers {
                links: &plane.links,
                ssh: &plane.ssh,
                runtime: &plane.runtime,
                worker: plane.worker_runtime.as_ref(),
                compute_meter: plane.compute_meter.as_ref(),
                screens: &plane.screens,
                hosted: plane.hosted_backend(),
                local_hosted: plane.local_hosted.as_ref(),
                processes: plane.process_sessions(),
                local_process_managers: &plane.local_process_managers,
                pairings: &plane.pairings,
                updates: plane.computer_updates.as_ref(),
            },
            plugins: Plugins {
                mcp_tools: &plane.mcp_tools,
                catalog: &plane.catalog,
                indexes: &plane.package_indexes,
                deployment: plane.deployment_plugins.as_ref(),
                flags: plane.deployment_flags.as_ref(),
            },
            billing: Billing {
                client: &plane.model,
                models: plane.models.as_ref(),
            },
            delivery: Delivery {
                channels: plane.channels.as_deref(),
                presence: &plane.presence,
                events: &plane.events,
                temp_chat: &plane.temp_chat,
            },
            deployment: Deployment {
                authority: plane.authority.as_ref(),
                directory: plane.directory.as_ref(),
            },
            assist: LlmAssist {
                assist: &plane.assist,
                suggestions: &plane.suggestions,
                digests: &plane.digests,
                next_prompt: &plane.next_prompt,
            },
            reservations: &plane.quota_reservations,
            unsynced_deployment: &plane.unsynced_deployment,
            bot_host: plane,
            connection,
            browser_origin: plane.browser_origin(),
            external_origin: plane.external_origin.clone(),
            run_wake: None,
            library: None,
            management: None,
        }
    }

    /// The record.
    pub fn store(&self) -> &'a ProjectedStore {
        self.core.store
    }

    /// The in-process projection.
    pub fn state(&self) -> StateRef<'a> {
        self.core.state
    }

    /// The command-plane locks, in the one global order.
    pub(crate) fn locks(&self) -> &'a Locks {
        self.core.locks
    }

    /// The configuration values this running Space uses.
    pub fn config(&self) -> &'a SpaceConfig {
        self.core.config
    }

    /// The effective per-Bot Main-lane run limit.
    pub(crate) fn effective_max_concurrent_runs_per_bot(&self) -> u32 {
        self.core.effective_max_concurrent_runs_per_bot()
    }

    /// Accounts, device tokens, and pairings.
    pub fn identity(&self) -> &'a Identity {
        self.core.identity
    }

    /// The run queue a change to a Bot's authority admits through.
    pub(crate) fn runs(&self) -> &'a RunQueue {
        self.core.runs
    }

    /// The deployment topology this Space runs under.
    pub(crate) fn deployment(&self) -> DeploymentMode {
        self.core.deployment
    }

    /// The immutable identifier of this Space.
    #[cfg(test)]
    pub(crate) fn space_id(&self) -> &'a str {
        self.core.space_id
    }

    /// The File store.
    pub fn blobs(&self) -> &'a Blobs {
        self.files.blobs
    }

    /// The Provider keys.
    pub fn secrets(&self) -> &'a crate::secrets::Secrets {
        self.secrets.provider_keys
    }

    /// The OAuth client that plans and finishes a browser sign-in.
    pub fn oauth(&self) -> &'a OAuthClient {
        self.secrets.oauth
    }

    /// The live Computer channels.
    pub fn links(&self) -> &'a ComputerLinks {
        self.computers.links
    }

    /// The Space's SSH connections, one per SSH Computer.
    #[cfg(test)]
    pub(crate) fn ssh(&self) -> &'a SshPool {
        self.computers.ssh
    }

    /// Process-local state shared by this Space's commands and Run pumps.
    #[cfg(test)]
    pub(crate) fn runtime(&self) -> &'a crate::state::SharedRuntime {
        self.computers.runtime
    }

    /// The worker runtime, when this Space runs managed Desktops.
    pub fn worker(&self) -> Option<&'a WorkerRuntime> {
        self.computers.worker.map(|worker| worker.as_ref())
    }

    /// Bills worker-backed Hosted Computer sessions, when this Space runs Workers.
    pub(crate) fn compute_meter(&self) -> Option<&'a Arc<ComputeMeter>> {
        self.computers.compute_meter
    }

    /// The screens clients are watching.
    pub fn screens(&self) -> &'a Screens {
        self.computers.screens
    }

    /// Where this Space runs Hosted Computers.
    pub(crate) fn hosted(&self) -> HostedBackend {
        self.computers.hosted
    }

    /// The path root for a process-local Hosted Computer sandbox; absent for a
    /// Worker-backed or containerized Space.
    pub(crate) fn local_hosted(&self) -> Option<&'a LocalSandboxRoot> {
        self.computers.local_hosted
    }

    /// The process sessions this Space runs itself, for a Hosted Computer.
    pub(crate) fn processes(&self) -> &Arc<neha_bot::process_sessions::ProcessSessions> {
        &self.computers.processes
    }

    /// Successful MCP tool listings, shared by every command connection.
    pub(crate) fn mcp_tools(&self) -> &'a McpToolsCache {
        self.plugins.mcp_tools
    }

    /// The models.dev catalog and its cache.
    pub fn catalog(&self) -> &'a CatalogStore {
        self.plugins.catalog
    }

    /// Live desktop leases and session time zones.
    pub fn presence(&self) -> &'a Presence {
        self.delivery.presence
    }

    /// The live event stream a command may broadcast on.
    pub fn events(&self) -> &'a broadcast::Sender<Arc<neha::record::Event>> {
        self.delivery.events
    }

    /// The Control Plane authority every Space uses.
    pub fn authority(&self) -> &'a dyn SessionAuthority {
        self.deployment.authority
    }

    /// Per-Space in-memory tracker for active in-flight Model call reservations.
    pub(crate) fn quota_reservations(&self) -> &'a Arc<QuotaReservations> {
        self.reservations
    }

    /// Per-Space in-memory flag for deferred Deployment usage debits.
    pub(crate) fn unsynced_deployment(
        &self,
    ) -> &'a Arc<neha_record::billing::UnsyncedDeploymentFlag> {
        self.unsynced_deployment
    }

    /// The Bot host port a handler lends to a Bot-facing seam: the plane this
    /// context was built from, seen only through that port.
    pub(crate) fn bot_host(&self) -> &'a dyn BotHost {
        self.bot_host
    }

    /// The command plane behind this context.
    /// The WebSocket connection this command arrived on.
    pub fn connection(&self) -> Id {
        self.connection
    }

    /// Returns this context serving `connection` instead.
    #[must_use]
    pub fn with_connection(mut self, connection: Id) -> Self {
        self.connection = connection;
        self
    }

    /// The origin the browser client uses to reach this Space.
    pub fn browser_origin(&self) -> &str {
        &self.browser_origin
    }

    /// The external HTTPS origin the deployment serves this Space on, when
    /// one is configured.
    pub fn external_origin(&self) -> Option<&str> {
        self.external_origin.as_deref()
    }

    /// The pump handles a reset or a screen release wakes after recording.
    ///
    /// Only the HTTP server's context carries these handles.
    pub(crate) fn run_wake(&self) -> Option<&Arc<RunDeps>> {
        self.run_wake.as_ref()
    }

    /// Moves a management lock this caller already holds into the context, so
    /// a handler called under it borrows this hold instead of taking a second.
    pub(crate) fn hold_management(&mut self, guard: LockGuard<'a>) {
        self.management = Some(guard);
    }

    /// Releases the management hold the caller moved into the context, so work
    /// after a handler's append holds no lock a Bot or another management
    /// write needs.
    pub(crate) fn release_management(&mut self) {
        self.management = None;
    }

    /// Moves a library lock this caller already holds into the context, so a
    /// handler called under it borrows this hold instead of taking a second.
    pub(crate) fn hold_library(&mut self, guard: LockGuard<'a>) {
        self.library = Some(guard);
    }

    /// Lend existing holds without moving either guard out of its owner.
    pub(crate) fn lent_locks(&self) -> LentLocks<'_, 'a> {
        LentLocks {
            locks: self.core.locks,
            management: self.management.as_ref(),
            library: self.library.as_ref(),
        }
    }

    /// Reads the Deployment's current plugin settings and OAuth clients.
    ///
    /// Falls back to this Space's startup configuration when no Control Plane
    /// seam is installed.
    #[cfg(test)]
    pub(crate) async fn deployment_plugins(
        &self,
    ) -> Result<crate::seam::DeploymentPluginSnapshot, ApiError> {
        self.plugins.snapshot(self.core.config).await
    }

    /// The Control Plane's Deployment plugin settings seam itself, for a
    /// caller that resolves the snapshot later with its own configuration.
    #[cfg(test)]
    pub(crate) fn deployment_plugins_seam(&self) -> Option<&'a Arc<dyn DeploymentPlugins>> {
        self.plugins.deployment
    }

    /// Returns the effective deployment feature flag ruleset.
    pub(crate) fn deployment_flags(&self) -> Arc<neha::flags::FlagRuleSet> {
        self.plugins.ruleset(self.core.config)
    }

    /// Returns the parsed Space identifier and Deployment Models seam, when
    /// this Space runs under a Control Plane that hosts Models.
    pub(crate) fn delegated_models(&self) -> Option<(Id, &'a Arc<dyn DelegatedModels>)> {
        self.billing.delegated_models(self.core.space_id)
    }

    /// The handles Auto review and assist Model resolution read.
    pub(crate) fn review_source(&self) -> ReviewSource<'a> {
        ReviewSource {
            state: self.core.state,
            approvals: &self.core.config.approvals,
            secrets: self.secrets.provider_keys,
            store: self.core.store,
            identity: self.core.identity,
            deployment: self.delegated_models(),
            catalog: Some(self.plugins.catalog),
        }
    }

    /// The handles one lightweight assist call reads besides its prompt.
    pub(crate) fn assist_deps(&self) -> AssistDeps<'_> {
        AssistDeps {
            source: self.review_source(),
            space_id: self.core.space_id,
            expiry: &self.core.expiry,
            reservations: self.reservations,
            unsynced_deployment: self.unsynced_deployment,
            worker: self.computers.worker,
        }
    }

    /// Runs the shared lightweight assist helper without caching its raw reply.
    ///
    /// A caller that validates the reply itself uses this path so an invalid
    /// or off-spec answer is retried on the next call instead of being served
    /// from the assist cache; only the caller's own validated result is kept.
    #[cfg(test)]
    pub(crate) async fn assist_complete_uncached(
        &self,
        acting: Id,
        prompt: crate::assist_llm::AssistPrompt,
    ) -> Option<String> {
        self.assist
            .assist
            .complete_uncached(&self.assist_deps(), acting, prompt)
            .await
    }
}

/// Builds a [`CommandContext`] from the handles one command plane owns.
///
/// Every setter replaces one handle or per-command value; nothing else in the
/// context changes, so a test or the server adjusts exactly what differs from
/// the plane's own configuration.
#[must_use]
pub(crate) struct CommandContextBuilder<'a> {
    context: CommandContext<'a>,
}

impl<'a> CommandContextBuilder<'a> {
    /// The configuration values this context reports.
    #[cfg(test)]
    pub(crate) fn config(mut self, config: &'a SpaceConfig) -> Self {
        self.context.core.config = config;
        self
    }

    /// The deployment topology this context reports.
    #[cfg(test)]
    pub(crate) fn deployment(mut self, deployment: DeploymentMode) -> Self {
        self.context.core.deployment = deployment;
        self
    }

    /// The live Computer channels.
    #[cfg(test)]
    pub(crate) fn links(mut self, links: &'a ComputerLinks) -> Self {
        self.context.computers.links = links;
        self
    }

    /// The Space's SSH connections.
    #[cfg(test)]
    pub(crate) fn ssh(mut self, ssh: &'a SshPool) -> Self {
        self.context.computers.ssh = ssh;
        self
    }

    /// The Worker manager, when this context's Space runs managed Desktops.
    #[cfg(test)]
    pub(crate) fn worker(mut self, worker: Option<&'a Arc<WorkerRuntime>>) -> Self {
        self.context.computers.worker = worker;
        self
    }

    /// Where this Space runs Hosted Computers.
    #[cfg(test)]
    pub(crate) fn hosted(mut self, hosted: HostedBackend) -> Self {
        self.context.computers.hosted = hosted;
        self
    }

    /// The process-local Hosted Computer sandbox root, if any.
    #[cfg(test)]
    pub(crate) fn local_hosted(mut self, local_hosted: Option<&'a LocalSandboxRoot>) -> Self {
        self.context.computers.local_hosted = local_hosted;
        self
    }

    /// The Space's Computer update distributor, when a test installs one.
    #[cfg(test)]
    pub(crate) fn updates(mut self, updates: Option<&'a Arc<ComputerUpdates>>) -> Self {
        self.context.computers.updates = updates;
        self
    }

    /// The File store.
    #[cfg(test)]
    pub(crate) fn blobs(mut self, blobs: &'a Blobs) -> Self {
        self.context.files.blobs = blobs;
        self
    }

    /// The Control Plane's Deployment plugin settings seam.
    #[cfg(test)]
    pub(crate) fn deployment_plugins(
        mut self,
        plugins: Option<&'a Arc<dyn DeploymentPlugins>>,
    ) -> Self {
        self.context.plugins.deployment = plugins;
        self
    }

    /// The Deployment's feature flag seam.
    #[cfg(test)]
    pub(crate) fn deployment_flags(mut self, flags: Option<&'a Arc<dyn DeploymentFlags>>) -> Self {
        self.context.plugins.flags = flags;
        self
    }

    /// The Deployment-hosted Models and Space credit accounting seam.
    #[cfg(test)]
    pub(crate) fn models(mut self, models: Option<&'a Arc<dyn DelegatedModels>>) -> Self {
        self.context.billing.models = models;
        self
    }

    /// The Control Plane authority.
    #[cfg(test)]
    pub(crate) fn authority(mut self, authority: &'a dyn SessionAuthority) -> Self {
        self.context.deployment.authority = authority;
        self
    }

    /// The Space's external chat connections.
    pub(crate) fn channels(mut self, channels: Option<&'a crate::channel::Channels>) -> Self {
        self.context.delivery.channels = channels;
        self
    }

    /// The pump handles a reset wakes once its mark is gone.
    pub(crate) fn run_wake(mut self, run_wake: Option<Arc<RunDeps>>) -> Self {
        self.context.run_wake = run_wake;
        self
    }

    /// The origin the browser client uses to reach this Space.
    pub(crate) fn browser_origin(mut self, browser_origin: impl Into<String>) -> Self {
        self.context.browser_origin = browser_origin.into();
        self
    }

    /// The external HTTPS origin the deployment serves this Space on.
    #[cfg(test)]
    pub(crate) fn external_origin(mut self, external_origin: Option<String>) -> Self {
        self.context.external_origin = external_origin;
        self
    }

    /// Finishes the context.
    pub(crate) fn build(self) -> CommandContext<'a> {
        self.context
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Returns whether another task can take the management lock now.
    ///
    /// The probe runs in its own task, outside the test's command root, so
    /// it only observes the mutex and never the rank check.
    async fn management_free(locks: &Locks) -> bool {
        tokio::time::timeout(Duration::from_millis(250), locks.management())
            .await
            .is_ok()
    }

    /// A hold moved into the context is borrowed by the handler: inside a
    /// command root a second take would trip the rank check and panic, the
    /// lock stays held for the context's life, and it is released after it.
    #[tokio::test]
    async fn a_lent_management_lock_is_borrowed_not_retaken() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let locks = space.plane.locks.clone();
        let mut context = space.plane.dispatch_context(Id::new());
        assert!(management_free(&locks).await);
        context.hold_management(locks.management().await);
        assert!(!management_free(&locks).await, "the context owns the hold");
        crate::commands::command_root(async {
            let _held = context.lent_locks().management().await;
            let _library = context.lent_locks().library().await;
        })
        .await;
        drop(context);
        assert!(
            management_free(&locks).await,
            "the lock leaves with the context"
        );
    }

    /// Without a lent hold the handler's guard acquires the lock itself and
    /// releases it when the guard drops.
    #[tokio::test]
    async fn a_taken_management_lock_is_released_with_its_guard() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let context = space.plane.dispatch_context(Id::new());
        assert!(management_free(context.locks()).await);
        {
            let _held = context.lent_locks().management().await;
            assert!(!management_free(context.locks()).await);
        }
        assert!(management_free(context.locks()).await);
    }
}
