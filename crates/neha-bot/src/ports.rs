//! The narrow ports the Bot runtime uses for its delivery, Model, Computer,
//! quota, and Run-execution capabilities.
//!
//! The Bot domain owns the Traits; `neha-space`'s `commands` layer implements
//! them over the Space's Model adapter, Computer links, quotas, event fanout,
//! and Run execution. [`PlaneHolder`] is the owned bundle one Run pump and its
//! [`RunDeps`](crate::run::RunDeps) carry; `commands` builds one from its
//! `CommandPlane`, and the Bot code sees only these domain handles.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use neha::billing::UsageMeter;
use neha::computer::Picture;
use neha::config::{ApprovalsConfig, LimitsConfig};
use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{Event, SshComputerConfig};
use neha::surface::{ProviderProtocol, Thinking};
use neha::time::Timestamp;
use neha::usage::ProviderScope;
use tokio::sync::broadcast;

use crate::automation::StandingControl;
use crate::expiry::Expiry;
use crate::process_sessions::ProcessSessions;
use crate::run::Finished;
use crate::run::PendingRun;
use crate::run::auto_review::{ReviewResolution, ReviewTarget};
use crate::run::ssh_plan::{SshCreatePlan, SshCreateTarget};
use crate::runtime::SharedRuntime;
use neha_record::locks::{LockGuard, Locks};
use neha_record::state::{
    BotView, ModelView, ProviderView, RunView, SharedState, StandingWorkView, StateRef,
};
use neha_record::store::{ProjectedStore, RecordBackend};

/// Where pictures and files are stored for the record to name.
pub trait BotBlobPort: Send + Sync {
    /// Reads the bytes stored under one SHA-256 digest.
    fn get<'a>(&'a self, digest: &'a str) -> BoxFuture<'a, Result<Vec<u8>, String>>;
    /// Stores bytes under their SHA-256 digest and returns that digest.
    fn put_slice<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<String, String>>;
}

/// The Space's sealed credentials, as the Bot runtime needs them.
pub trait BotSecrets: neha_vault::VaultSealer + Send + Sync {
    /// Returns whether a one-time legacy secret import is still pending.
    fn legacy_import_pending(&self) -> bool;
    /// Seals and stores one named auxiliary secret.
    fn put_named_secret<'a>(
        &'a self,
        name: &'a str,
        value: &'a [u8],
    ) -> BoxFuture<'a, Result<(), String>>;
    /// Returns one named auxiliary secret, when it is stored.
    fn get_named_secret<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;
    /// Removes one named auxiliary secret.
    fn delete_named_secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

/// The managed process sessions of one local Computer, as the registry uses them.
pub trait BotProcessManager: Send + Sync + Any {
    /// Subscribes to the manager's session events.
    fn attach_events(&self) -> tokio::sync::mpsc::UnboundedReceiver<neha::computer::SessionEvent>;
    /// Reclaims the exited background sessions whose retention ran out.
    fn reclaim_expired_background(&self) -> usize;
    /// Ends the background sessions one owner scope names.
    fn stop_scope(&self, bot: &str, owner_key: Option<&str>, session: Option<&str>);
    /// Returns the concrete manager for app-side adapters.
    fn as_any(&self) -> &dyn Any;
}

/// Builds the process manager of one local Computer.
pub trait BotProcessManagerFactory: Send + Sync {
    /// Builds one manager whose session ids start with `scope`.
    fn new_manager(&self, scope: String) -> Arc<dyn BotProcessManager>;
}

/// The default factory used where no app adapter injected a real manager.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopManagerFactory;

impl BotProcessManagerFactory for NoopManagerFactory {
    fn new_manager(&self, scope: String) -> Arc<dyn BotProcessManager> {
        Arc::new(NoopProcessManager::new(scope))
    }
}

/// A process manager that owns no process, for domain tests.
pub struct NoopProcessManager {
    #[allow(dead_code)]
    scope: String,
    events:
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<neha::computer::SessionEvent>>>,
}

impl NoopProcessManager {
    /// Builds one empty manager.
    pub fn new(scope: impl Into<String>) -> Self {
        Self {
            scope: scope.into(),
            events: std::sync::Mutex::new(None),
        }
    }
}

impl BotProcessManager for NoopProcessManager {
    fn attach_events(&self) -> tokio::sync::mpsc::UnboundedReceiver<neha::computer::SessionEvent> {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        *self
            .events
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(sender);
        receiver
    }

    fn reclaim_expired_background(&self) -> usize {
        0
    }

    fn stop_scope(&self, _bot: &str, _owner_key: Option<&str>, _session: Option<&str>) {}

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A Bot-hosted Computer's access capabilities, as the Bot runtime reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotComputerAccess {
    /// Whether the owner may grant folders and name a run's directory.
    pub grants: bool,
    /// Whether the owner may turn a Bot's full access on.
    pub full_access: bool,
    /// Whether the Computer accepts a Run working directory.
    pub supports_cwd: bool,
    /// The path style of that directory.
    pub path_style: PathStyle,
    /// Whether the machine sandboxes runs.
    pub sandboxed: bool,
}

impl Default for BotComputerAccess {
    fn default() -> Self {
        Self {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: PathStyle::Posix,
            sandboxed: true,
        }
    }
}

/// The closed failure vocabulary of one failed MCP discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotToolFailureStatus {
    /// The action or tool call failed.
    Failed,
    /// The action timed out.
    TimedOut,
    /// The action outcome is unknown.
    Unknown,
}

/// The delivery decision one finished Subagent's Board Task claim implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotDeliveryDecision {
    /// The child's Thread is not a live Board Task claim: use the ordinary rule.
    Ordinary,
    /// Queue one delivery Run continuing this binding Run.
    Continue { parent: Id },
    /// Nothing to queue now: the claim is not ready, or this result is stale.
    Wait,
    /// The exhausted wake-up budget failed the Task; schedule this Group once
    /// the caller releases the Bot's gate.
    Settled { chat: Id },
}

/// The live Computer channels and SSH capabilities a Run works with.
pub trait BotLinksPort: Send + Sync {
    /// Returns whether a Computer currently has a live channel.
    fn online(&self, computer: Id) -> bool;
    /// Returns the path style a Computer's workspace uses.
    fn path_style(&self, computer: Id) -> PathStyle;
    /// Returns the path style a Computer's handshake declared, when this Space
    /// process has observed one.
    fn declared_path_style(&self, computer: Id) -> Option<PathStyle> {
        let _ = computer;
        None
    }
    /// Returns whether this Space runs Worker-backed Hosted Computers.
    fn hosted_workers(&self) -> bool;
    /// Returns the channel version a Computer last reported.
    fn channel_version(&self, computer: Id) -> Option<u32>;
    /// Returns the access capabilities a channel Computer reported.
    fn access_capabilities(&self, computer: Id) -> BotComputerAccess;
    /// Returns what paths a Computer reports as denied or allowed outright.
    fn read_isolation(&self, computer: Id) -> Option<neha::computer::ReadIsolationReport>;
    /// Takes the revocation lock shared with Computer revoke commands.
    fn lock_revocations(&self) -> BoxFuture<'_, LockGuard<'_>>;
    /// Tells the subscribers of one Computer's background processes that its
    /// processes changed.
    fn notify_background_changed(&self, computer: Id, acting: Option<Id>);
    /// Tells one Computer to end one owner's background sessions, or one
    /// session when `session` names it.
    fn stop_background_scope(
        &self,
        computer: Id,
        bot: &str,
        owner_key: Option<&str>,
        session: Option<&str>,
    );
    /// Returns the origin a Local Computer's daemon reaches.
    fn origin(&self, computer: Id) -> Option<String>;
    /// Returns the public Host a daemon's bot environment carries.
    fn public_host(&self) -> Option<String>;
    /// Returns whether a Computer offers screen tools of the given kind.
    fn offers_screen(&self, computer: Id, kind: &str) -> bool;
    /// Returns whether a Computer offers app control to the acting User.
    fn offers_apps(&self, computer: &neha_record::state::ComputerView, acting: Id) -> bool;
    /// Returns whether a Local Computer supports local screen control.
    fn supports_local_control(&self, computer: Id) -> bool;
    /// Returns whether the Space holds this Computer out for a Workspace reset.
    ///
    /// The reset mark is process-local Space state: a reset holds every Run
    /// on its Computer until the Workspace is ready again.
    fn computer_resetting(&self, computer: Id) -> bool;
}

/// The SSH capabilities a Bot's approval and management flows ask for.
pub trait BotComputerPort: Send + Sync {
    /// Returns the settings digest binding one SSH Computer's approval card.
    fn ssh_settings_digest(&self, config: &SshComputerConfig, workspace: &str) -> String;
    /// Returns whether a read-only SSH Computer refuses this tool outright.
    fn ssh_read_only_refusal(&self, tool: &str) -> Option<&'static str>;
    /// Probes one SSH host and pins the host key an approval card records.
    fn preflight_ssh_create<'a>(
        &'a self,
        target: &'a SshCreateTarget,
    ) -> BoxFuture<'a, Result<SshCreatePlan, crate::error::BotError>>;
    /// Decodes one stored JPEG into a Picture the Model can read.
    fn picture_from_jpeg(&self, bytes: Vec<u8>) -> Option<Picture>;
}

/// The delivery, metrics, event, and membership services a Bot calls on its
/// Space.
pub trait BotHost: Send + Sync {
    /// Publishes committed events to the internal bus and live connections.
    fn publish(&self, events: &[Event]);
    /// Counts one store failure under the given operation name.
    fn store_error(&self, operation: &str);
    /// Counts one failed tool action.
    fn tool_failure(&self, tool: &str, server: bool, status: BotToolFailureStatus);
    /// Resumes the runs whose wait for control one freed screen ends.
    fn resume_if_free<'a>(&'a self, run: Id) -> BoxFuture<'a, Vec<Id>>;
    /// Decides what one finished Subagent of a Board Task implies.
    fn board_delivery<'a>(
        &'a self,
        bot: Id,
        child: &'a RunView,
    ) -> BoxFuture<'a, Result<BotDeliveryDecision, crate::error::BotError>>;
    /// Returns whether one local Account still belongs to its delegated Space.
    fn delegated_member_active<'a>(
        &'a self,
        account: Id,
    ) -> BoxFuture<'a, Result<bool, crate::error::BotError>>;
    /// Admits one Bot-originated write.
    fn admit_write<'a>(
        &'a self,
        acting: Id,
        write: bool,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), crate::error::BotError>>;
    /// Claims the ready Board Tasks one Container settlement unlocks.
    fn schedule_container<'a>(&'a self, chat: Id) -> BoxFuture<'a, Result<Vec<Id>, String>>;
    /// Returns the Space's ephemeral runtime state, when the host has one.
    fn runtime(&self) -> Option<SharedRuntime>;
    /// Returns whether one Computer's Workspace is resetting, or the host
    /// cannot tell; a host that cannot read its runtime keeps Runs off the
    /// Computer.
    fn computer_resetting(&self, computer: Id) -> bool;
}

/// The write-admission port the Canvas and Memory gates use.
pub trait BotWriteGate: Send + Sync {
    /// Admits one Bot-originated write.
    fn gate_write<'a>(
        &'a self,
        acting: Id,
        write: bool,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), crate::error::BotError>>;
}

/// The quota, billing, and Hosted Compute surface a Bot asks about.
pub trait BotQuotaPort: Send + Sync {
    /// Returns why a Computer stopped admitting new work.
    fn draining_reason(&self, computer: Id) -> Option<String>;
    /// Returns whether a worker-backed Hosted Computer bills at a nonzero rate.
    fn hosted_compute_billed(&self) -> BoxFuture<'_, bool>;
    /// Checks a Run's pre-flight Model quota and returns the refusal answer.
    #[allow(clippy::too_many_arguments)]
    fn check_run_quota<'a>(
        &'a self,
        store: &'a dyn RecordBackend,
        scope: ProviderScope,
        model_name: &'a str,
        model_priced: bool,
        acting: Id,
        now: Timestamp,
        in_group: bool,
    ) -> BoxFuture<'a, Result<(), crate::error::BotError>>;
    /// Checks one Standing Work firing's Model quota.
    ///
    /// Returns `Some(detail)` when the firing must skip as quota-exceeded.
    fn standing_quota_refusal<'a>(
        &'a self,
        state: StateRef<'a>,
        work: &'a StandingWorkView,
        in_group: bool,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<String>>;
}

/// The provider-neutral Model call one step or private compaction makes.
pub struct PrivateModelCall<'a> {
    /// The Provider endpoint.
    pub base_url: &'a str,
    /// The unsealed Provider API key.
    pub api_key: &'a str,
    /// The Model name.
    pub model: &'a str,
    /// The Provider identifier.
    pub provider: &'a str,
    /// The Provider's ownership scope.
    pub provider_scope: ProviderScope,
    /// The protocol the Provider speaks.
    pub protocol: ProviderProtocol,
    /// The Model's thinking mapping.
    pub thinking: Option<Thinking>,
    /// Whether the Model accepts image input.
    pub reads_images: bool,
    /// The Run's cache-affinity key.
    pub cache_key: Option<String>,
    /// The Run budget checked before every Provider attempt.
    pub budget: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    /// The usage meter that gates and bills the call.
    pub meter: Option<Arc<dyn UsageMeter>>,
}

/// The resolved Model a Run starts with.
#[derive(Debug)]
pub struct ResolvedRunModel {
    /// The resolved Model.
    pub model: ModelView,
    /// The resolved Provider.
    pub provider: ProviderView,
    /// The unsealed Provider key.
    pub api_key: String,
    /// The resolved thinking level.
    pub thinking: Option<neha::surface::ThinkingLevel>,
}

/// The Model adapter a Run and its Auto review call.
pub trait BotModelPort: Send + Sync {
    /// Runs one Model call through the loop's provider-neutral seam.
    fn complete<'a>(
        &'a self,
        call: &'a PrivateModelCall<'a>,
        request: neha_loop::ModelRequest,
    ) -> BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>>;
    /// Resolves Auto review's effective Model and callable target.
    fn resolve_review<'a>(&'a self, acting: Id) -> BoxFuture<'a, ReviewResolution>;
    /// Sends one Auto review request and returns its reply text.
    fn review_chat<'a>(
        &'a self,
        target: &'a ReviewTarget,
        system: &'a str,
        user: &'a str,
        max_output: u32,
        draining: &'a (dyn Fn() -> Result<(), String> + Send + Sync),
        meter: Option<&'a dyn UsageMeter>,
    ) -> BoxFuture<'a, Result<String, ()>>;
    /// Resolves the Model, Provider, key, and thinking a Run starts with.
    fn resolve_run_model<'a>(
        &'a self,
        store: Option<&'a dyn RecordBackend>,
        state: StateRef<'a>,
        bot: &'a BotView,
        acting: Id,
        default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> BoxFuture<'a, Result<ResolvedRunModel, crate::error::BotError>>;
}

/// The Run execution entry points the Bot queue calls.
pub trait BotRunExecutor: Send + Sync {
    /// Runs one queued or resumed Run to its next safe point.
    fn finish_run<'a>(
        &'a self,
        deps: &'a crate::run::RunDeps,
        pending: PendingRun,
    ) -> BoxFuture<'a, Result<Finished, crate::error::BotError>>;
    /// Runs one quiet Watcher check.
    fn finish_quiet_run<'a>(
        &'a self,
        deps: &'a crate::run::RunDeps,
        pending: PendingRun,
    ) -> BoxFuture<'a, Result<Finished, crate::error::BotError>>;
    /// Resumes one Run after a wait or an interruption.
    fn resume_run<'a>(
        &'a self,
        deps: &'a crate::run::RunDeps,
        run: &'a RunView,
        recovered_at_takeover: bool,
    ) -> BoxFuture<'a, Result<Finished, crate::error::BotError>>;
}

/// The domain handles and ports one Run pump and its Run logs share.
///
/// `commands` builds this from its `CommandPlane`; the Bot code never names
/// the command plane or the server. The `app` keepalive holds the composition
/// root's own handle so an app-side adapter can recover its concrete plane.
pub struct PlaneHolder {
    /// The Space's record.
    pub store: Arc<ProjectedStore>,
    /// The in-process projection.
    pub state: SharedState,
    /// The live event stream.
    pub events: broadcast::Sender<Event>,
    /// The per-Bot Run queue.
    pub runs: Arc<crate::run::RunQueue>,
    /// The command-plane locks in their global order.
    pub locks: Arc<Locks>,
    /// Where pictures and files are stored for the record to name.
    pub blobs: Arc<dyn BotBlobPort>,
    /// The Space's secrets.
    pub secrets: Arc<dyn BotSecrets>,
    /// The unattended wait clock and limits.
    pub expiry: Expiry,
    /// Standing Work limits and decision lock.
    pub standing: Arc<StandingControl>,
    /// Set once the Space begins closing.
    pub closed: Arc<AtomicBool>,
    /// The Space's ephemeral runtime state.
    pub runtime: SharedRuntime,
    /// The managed process sessions this process knows about.
    pub process_sessions: Arc<ProcessSessions>,
    /// Limits for work that waits without its User.
    pub limits: LimitsConfig,
    /// How Auto review judges an action that would otherwise ask.
    pub approvals: ApprovalsConfig,
    /// Whether this Space has a process-local Hosted Computer root.
    pub local_hosted: bool,
    /// Whether this Space runs a Worker runtime.
    pub workers: bool,
    /// The live Computer channels.
    pub links: Arc<dyn BotLinksPort>,
    /// The SSH capability adapter.
    pub computer: Arc<dyn BotComputerPort>,
    /// The delivery, metrics, and membership host.
    pub host: Arc<dyn BotHost>,
    /// The quota and Hosted Compute port.
    pub quota: Arc<dyn BotQuotaPort>,
    /// The Run execution entry points.
    pub executor: Arc<dyn BotRunExecutor>,
    /// The composition root handle, kept alive for app-side consumers.
    app: Arc<dyn Any + Send + Sync>,
}

impl PlaneHolder {
    /// Builds one holder from the domain handles and ports `commands` owns.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<ProjectedStore>,
        state: SharedState,
        events: broadcast::Sender<Event>,
        runs: Arc<crate::run::RunQueue>,
        locks: Arc<Locks>,
        blobs: Arc<dyn BotBlobPort>,
        secrets: Arc<dyn BotSecrets>,
        expiry: Expiry,
        standing: Arc<StandingControl>,
        closed: Arc<AtomicBool>,
        runtime: SharedRuntime,
        process_sessions: Arc<ProcessSessions>,
        limits: LimitsConfig,
        approvals: ApprovalsConfig,
        local_hosted: bool,
        workers: bool,
        links: Arc<dyn BotLinksPort>,
        computer: Arc<dyn BotComputerPort>,
        host: Arc<dyn BotHost>,
        quota: Arc<dyn BotQuotaPort>,
        executor: Arc<dyn BotRunExecutor>,
        app: Arc<dyn Any + Send + Sync>,
    ) -> Self {
        Self {
            store,
            state,
            events,
            runs,
            locks,
            blobs,
            secrets,
            expiry,
            standing,
            closed,
            runtime,
            process_sessions,
            limits,
            approvals,
            local_hosted,
            workers,
            links,
            computer,
            host,
            quota,
            executor,
            app,
        }
    }

    /// Returns whether the owning Space has begun closing.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Returns the managed process sessions this process knows about.
    pub fn process_sessions(&self) -> Arc<ProcessSessions> {
        Arc::clone(&self.process_sessions)
    }

    /// Recovers the concrete composition-root handle the app-side adapters use.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub fn app_arc<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        Arc::clone(&self.app).downcast::<T>().ok()
    }

    /// Borrows the concrete composition-root handle an app-side consumer holds.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub fn app_ref<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.app.as_ref().downcast_ref::<T>()
    }
}
