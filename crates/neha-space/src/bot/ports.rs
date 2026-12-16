//! The narrow ports the Bot runtime uses for its delivery, Model, Computer,
//! quota, and Run-execution capabilities.
//!
//! The Bot domain owns the Traits; `neha-space`'s `commands` layer implements
//! them over the Space's Model adapter, Computer links, quotas, event fanout,
//! and Run execution. [`PlaneHolder`] is the owned bundle one Run pump and its
//! [`RunDeps`](crate::bot::run::RunDeps) carry; `commands` builds one from its
//! `CommandPlane`, and the Bot code sees only these domain handles.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use neha::billing::UsageMeter;
use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{Event, SshComputerConfig};
use neha::surface::{ProviderProtocol, Thinking};
use neha::time::Timestamp;
use neha::usage::ProviderScope;
use tokio::sync::broadcast;

use crate::blobs::Blobs;
use crate::bot::automation::StandingControl;
use crate::bot::expiry::Expiry;
use crate::bot::process_sessions::ProcessSessions;
use crate::bot::run::Finished;
use crate::bot::run::PendingRun;
use crate::bot::run::auto_review::{ReviewResolution, ReviewTarget};
use crate::bot::run::ssh_plan::{SshCreatePlan, SshCreateTarget};
use crate::config::SpaceConfig;
use crate::locks::{LockGuard, Locks};
use crate::secrets::Secrets;
use crate::state::{
    BotView, ModelView, ProviderView, RunView, SharedRuntime, SharedState, StandingWorkView,
    StateRef,
};
use crate::store::{ProjectedStore, RecordBackend};

/// A Bot-hosted Computer's access capabilities, as the Bot runtime reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BotComputerAccess {
    /// Whether the owner may grant folders and name a run's directory.
    pub(crate) grants: bool,
    /// Whether the owner may turn a Bot's full access on.
    pub(crate) full_access: bool,
    /// Whether the Computer accepts a Run working directory.
    pub(crate) supports_cwd: bool,
    /// The path style of that directory.
    pub(crate) path_style: PathStyle,
    /// Whether the machine sandboxes runs.
    pub(crate) sandboxed: bool,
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
pub(crate) enum BotToolFailureStatus {
    /// The action or tool call failed.
    Failed,
    /// The action timed out.
    TimedOut,
    /// The action outcome is unknown.
    Unknown,
}

/// The delivery decision one finished Subagent's Board Task claim implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BotDeliveryDecision {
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
pub(crate) trait BotLinksPort: Send + Sync {
    /// Returns whether a Computer currently has a live channel.
    fn online(&self, computer: Id) -> bool;
    /// Returns the path style a Computer's workspace uses.
    fn path_style(&self, computer: Id) -> PathStyle;
    /// Returns whether this Space runs Worker-backed Hosted Computers.
    fn hosted_workers(&self) -> bool;
    /// Returns the channel version a Computer last reported.
    fn channel_version(&self, computer: Id) -> Option<u32>;
    /// Returns the access capabilities a channel Computer reported.
    fn access_capabilities(&self, computer: Id) -> BotComputerAccess;
    /// Returns what paths a Computer reports as denied or allowed outright.
    fn read_isolation(&self, computer: Id) -> Option<neha_computer::channel::ReadIsolationReport>;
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
    fn offers_apps(&self, computer: &crate::state::ComputerView, acting: Id) -> bool;
    /// Returns whether a Local Computer supports local screen control.
    fn supports_local_control(&self, computer: Id) -> bool;
}

/// The SSH capabilities a Bot's approval and management flows ask for.
pub(crate) trait BotComputerPort: Send + Sync {
    /// Returns the settings digest binding one SSH Computer's approval card.
    fn ssh_settings_digest(&self, config: &SshComputerConfig, workspace: &str) -> String;
    /// Returns whether a read-only SSH Computer refuses this tool outright.
    fn ssh_read_only_refusal(&self, tool: &str) -> Option<&'static str>;
    /// Probes one SSH host and pins the host key an approval card records.
    fn preflight_ssh_create<'a>(
        &'a self,
        target: &'a SshCreateTarget,
    ) -> BoxFuture<'a, Result<SshCreatePlan, crate::bot::error::BotError>>;
}

/// The delivery, metrics, event, and membership services a Bot calls on its
/// Space.
pub(crate) trait BotHost: Send + Sync {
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
    ) -> BoxFuture<'a, Result<BotDeliveryDecision, crate::bot::error::BotError>>;
    /// Returns whether one local Account still belongs to its delegated Space.
    fn delegated_member_active<'a>(
        &'a self,
        account: Id,
    ) -> BoxFuture<'a, Result<bool, crate::bot::error::BotError>>;
    /// Admits one Bot-originated write.
    fn admit_write<'a>(
        &'a self,
        acting: Id,
        write: bool,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), crate::bot::error::BotError>>;
    /// Claims the ready Board Tasks one Container settlement unlocks.
    fn schedule_container<'a>(&'a self, chat: Id) -> BoxFuture<'a, Result<Vec<Id>, String>>;
    /// Returns the Space's ephemeral runtime state, when the host has one.
    fn runtime(&self) -> Option<SharedRuntime>;
}

/// The write-admission port the Canvas and Memory gates use.
pub(crate) trait BotWriteGate: Send + Sync {
    /// Admits one Bot-originated write.
    fn gate_write<'a>(
        &'a self,
        acting: Id,
        write: bool,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), crate::bot::error::BotError>>;
}

/// The quota, billing, and Hosted Compute surface a Bot asks about.
pub(crate) trait BotQuotaPort: Send + Sync {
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
    ) -> BoxFuture<'a, Result<(), crate::bot::error::BotError>>;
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
pub(crate) struct PrivateModelCall<'a> {
    /// The Provider endpoint.
    pub(crate) base_url: &'a str,
    /// The unsealed Provider API key.
    pub(crate) api_key: &'a str,
    /// The Model name.
    pub(crate) model: &'a str,
    /// The Provider identifier.
    pub(crate) provider: &'a str,
    /// The Provider's ownership scope.
    pub(crate) provider_scope: ProviderScope,
    /// The protocol the Provider speaks.
    pub(crate) protocol: ProviderProtocol,
    /// The Model's thinking mapping.
    pub(crate) thinking: Option<Thinking>,
    /// Whether the Model accepts image input.
    pub(crate) reads_images: bool,
    /// The Run's cache-affinity key.
    pub(crate) cache_key: Option<String>,
    /// The Run budget checked before every Provider attempt.
    pub(crate) budget: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    /// The usage meter that gates and bills the call.
    pub(crate) meter: Option<Arc<dyn UsageMeter>>,
}

/// The resolved Model a Run starts with.
#[derive(Debug)]
pub(crate) struct ResolvedRunModel {
    /// The resolved Model.
    pub(crate) model: ModelView,
    /// The resolved Provider.
    pub(crate) provider: ProviderView,
    /// The unsealed Provider key.
    pub(crate) api_key: String,
    /// The resolved thinking level.
    pub(crate) thinking: Option<neha::surface::ThinkingLevel>,
}

/// The Model adapter a Run and its Auto review call.
pub(crate) trait BotModelPort: Send + Sync {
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
        secrets: &'a Secrets,
        bot: &'a BotView,
        acting: Id,
        default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> BoxFuture<'a, Result<ResolvedRunModel, crate::bot::error::BotError>>;
}

/// The Run execution entry points the Bot queue calls.
pub(crate) trait BotRunExecutor: Send + Sync {
    /// Runs one queued or resumed Run to its next safe point.
    fn finish_run<'a>(
        &'a self,
        deps: &'a crate::bot::run::RunDeps,
        pending: PendingRun,
    ) -> BoxFuture<'a, Result<Finished, crate::bot::error::BotError>>;
    /// Runs one quiet Watcher check.
    fn finish_quiet_run<'a>(
        &'a self,
        deps: &'a crate::bot::run::RunDeps,
        pending: PendingRun,
    ) -> BoxFuture<'a, Result<Finished, crate::bot::error::BotError>>;
    /// Resumes one Run after a wait or an interruption.
    fn resume_run<'a>(
        &'a self,
        deps: &'a crate::bot::run::RunDeps,
        run: &'a RunView,
        recovered_at_takeover: bool,
    ) -> BoxFuture<'a, Result<Finished, crate::bot::error::BotError>>;
}

/// The domain handles and ports one Run pump and its Run logs share.
///
/// `commands` builds this from its `CommandPlane`; the Bot code never names
/// the command plane or the server. The `app` keepalive holds the composition
/// root's own handle so an app-side adapter can recover its concrete plane.
pub(crate) struct PlaneHolder {
    /// The Space's record.
    pub(crate) store: Arc<ProjectedStore>,
    /// The in-process projection.
    pub(crate) state: SharedState,
    /// The live event stream.
    pub(crate) events: broadcast::Sender<Event>,
    /// The per-Bot Run queue.
    pub(crate) runs: Arc<crate::bot::run::RunQueue>,
    /// The command-plane locks in their global order.
    pub(crate) locks: Arc<Locks>,
    /// Where pictures and files are stored for the record to name.
    pub(crate) blobs: Arc<Blobs>,
    /// The Space's secrets.
    pub(crate) secrets: Arc<Secrets>,
    /// The unattended wait clock and limits.
    pub(crate) expiry: Expiry,
    /// Standing Work limits and decision lock.
    pub(crate) standing: Arc<StandingControl>,
    /// Set once the Space begins closing.
    pub(crate) closed: Arc<AtomicBool>,
    /// The Space's ephemeral runtime state.
    pub(crate) runtime: SharedRuntime,
    /// The managed process sessions this process knows about.
    pub(crate) process_sessions: Arc<ProcessSessions>,
    /// The Space configuration.
    pub(crate) config: Arc<SpaceConfig>,
    /// Whether this Space has a process-local Hosted Computer root.
    pub(crate) local_hosted: bool,
    /// Whether this Space runs a Worker runtime.
    pub(crate) workers: bool,
    /// The live Computer channels.
    pub(crate) links: Arc<dyn BotLinksPort>,
    /// The SSH capability adapter.
    pub(crate) computer: Arc<dyn BotComputerPort>,
    /// The delivery, metrics, and membership host.
    pub(crate) host: Arc<dyn BotHost>,
    /// The quota and Hosted Compute port.
    pub(crate) quota: Arc<dyn BotQuotaPort>,
    /// The Run execution entry points.
    pub(crate) executor: Arc<dyn BotRunExecutor>,
    /// The composition root handle, kept alive for app-side consumers.
    app: Arc<dyn Any + Send + Sync>,
}

impl PlaneHolder {
    /// Builds one holder from the domain handles and ports `commands` owns.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: Arc<ProjectedStore>,
        state: SharedState,
        events: broadcast::Sender<Event>,
        runs: Arc<crate::bot::run::RunQueue>,
        locks: Arc<Locks>,
        blobs: Arc<Blobs>,
        secrets: Arc<Secrets>,
        expiry: Expiry,
        standing: Arc<StandingControl>,
        closed: Arc<AtomicBool>,
        runtime: SharedRuntime,
        process_sessions: Arc<ProcessSessions>,
        config: Arc<SpaceConfig>,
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
            config,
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
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Returns the managed process sessions this process knows about.
    pub(crate) fn process_sessions(&self) -> Arc<ProcessSessions> {
        Arc::clone(&self.process_sessions)
    }

    /// Recovers the concrete composition-root handle the app-side adapters use.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(crate) fn app_arc<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        Arc::clone(&self.app).downcast::<T>().ok()
    }

    /// Borrows the concrete composition-root handle an app-side consumer holds.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(crate) fn app_ref<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.app.as_ref().downcast_ref::<T>()
    }
}
