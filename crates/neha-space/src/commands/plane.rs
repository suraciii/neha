//! The shared command authority used by client commands and Bot tools.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use neha::id::Id;
use tokio::sync::broadcast;

use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::{DeploymentMode, SpaceConfig};
use crate::error::{ApiError, identity_error};
use crate::fanout::FanoutRouter;
use crate::identity::PairingAttempts;
use crate::identity::{Account, Identity};
use crate::local::LocalSandboxRoot;
use crate::oauth::OAuthClient;
use crate::package_index::PackageIndexCache;
use crate::presence::Presence;
use crate::screens::Screens;
use crate::seam::{DelegatedModels, HostedComputePricing, SessionAuthority, SpaceDirectory};
use crate::secrets::Secrets;
use crate::state::SharedRuntime;
use crate::workers::WorkerRuntime;
use neha_blob::blobs::Blobs;
use neha_bot::automation::{AutomationControl, AutomationOps};
use neha_bot::expiry::Expiry;
use neha_bot::run::RunQueue;
use neha_record_sql::store::ProjectedStore;
use neha_ssh::SshPool;

use super::{
    CommandContext, CommandContextBuilder, FileQuota, Locks, McpToolsCache, PendingSignIn,
};

/// Returns whether one local Account still belongs to its delegated Space.
pub(crate) async fn member_active(
    identity: &Identity,
    authority: &dyn SessionAuthority,
    space_id: &str,
    account: Id,
) -> Result<bool, ApiError> {
    if !authority.requires_delegated_subject() {
        return Ok(true);
    }
    let Some(subject) = identity
        .delegated_subject(account)
        .await
        .map_err(identity_error)?
    else {
        return Ok(false);
    };
    authority
        .member_active(space_id, &subject)
        .await
        .map_err(|message| {
            ApiError::internal(format!("delegated authentication failed: {message}"))
        })
}

pub use crate::space_backend::DepartureImpact;

/// The voice conversations open over this Space, one per Chat at most.
///
/// A voice session registers its Chat's [`VoiceSink`] when its socket opens
/// and the registration leaves with it. The Model adapter of every Run step
/// asks the registry for the sink of the Chat the Run works in: a Run with a
/// sink streams its reply's text deltas to the session as they arrive; every
/// other call — an ordinary chat, an assist, an Auto review, a compaction —
/// finds none and keeps its byte-for-byte non-streaming request.
#[derive(Default)]
pub(crate) struct VoiceSessions {
    sinks: std::sync::Mutex<HashMap<Id, Arc<VoiceSink>>>,
    #[cfg(any(test, feature = "test-support"))]
    working_delay: std::sync::Mutex<Option<std::time::Duration>>,
    #[cfg(any(test, feature = "test-support"))]
    held_chats: std::sync::Mutex<std::collections::HashSet<Id>>,
    #[cfg(any(test, feature = "test-support"))]
    held_counts: std::sync::Mutex<HashMap<Id, usize>>,
    #[cfg(any(test, feature = "test-support"))]
    hold_notify: tokio::sync::Notify,
}

/// Restores the default voice working-announcement delay when dropped.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub struct WorkingDelayGuard {
    sessions: Arc<VoiceSessions>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for WorkingDelayGuard {
    fn drop(&mut self) {
        *self
            .sessions
            .working_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// Releases one Chat's held voice Run events when dropped.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub struct RecordEventsHoldGuard {
    sessions: Arc<VoiceSessions>,
    chat: Id,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for RecordEventsHoldGuard {
    fn drop(&mut self) {
        self.sessions
            .held_chats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.chat);
        self.sessions.hold_notify.notify_waiters();
    }
}

/// Forwards one text delta of one Run to the voice session listening.
pub(crate) type VoiceDelta = Box<dyn Fn(Id, &str) + Send + Sync>;

/// Tells the voice session one Run's Provider attempt restarted.
pub(crate) type VoiceRestart = Box<dyn Fn(Id) + Send + Sync>;

/// Where a Run's reply text goes while a voice conversation listens.
pub(crate) struct VoiceSink {
    /// Forwards one non-empty text delta of one Run.
    pub(crate) delta: VoiceDelta,
    /// Tells the session one Run's Provider attempt restarted, so the text
    /// it buffered from the failed attempt is dropped.
    pub(crate) restart: VoiceRestart,
}

/// One registered voice sink; the Chat's entry leaves when this drops.
pub(crate) struct VoiceRegistration {
    chat: Id,
    sink: Arc<VoiceSink>,
    sessions: Arc<VoiceSessions>,
}

impl Drop for VoiceRegistration {
    fn drop(&mut self) {
        let mut sinks = self
            .sessions
            .sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A newer session on the same Chat may have registered after this
        // one's socket ended; only this registration's own sink leaves.
        if sinks
            .get(&self.chat)
            .is_some_and(|registered| Arc::ptr_eq(registered, &self.sink))
        {
            sinks.remove(&self.chat);
        }
    }
}

impl VoiceSessions {
    /// Shortens the wait before a running tool is announced on this Space.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_working_delay_for_test(
        self: &Arc<Self>,
        delay: std::time::Duration,
    ) -> WorkingDelayGuard {
        *self
            .working_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            (delay != std::time::Duration::ZERO).then_some(delay);
        WorkingDelayGuard {
            sessions: Arc::clone(self),
        }
    }

    /// Returns the working-announcement delay for this Space.
    pub(crate) fn working_delay(&self, default: std::time::Duration) -> std::time::Duration {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(delay) = self
            .working_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .filter(|delay| *delay != std::time::Duration::ZERO)
        {
            return delay;
        }
        default
    }

    /// Holds one Chat's voice Run events before local application on this Space.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn hold_record_events_for_test(self: &Arc<Self>, chat: Id) -> RecordEventsHoldGuard {
        self.held_chats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chat);
        self.held_counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chat, 0);
        self.hold_notify.notify_waiters();
        RecordEventsHoldGuard {
            sessions: Arc::clone(self),
            chat,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn record_events_held_for_test(&self, chat: Id) -> bool {
        self.held_chats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&chat)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_held_record_events_count_for_test(&self, chat: Id, count: usize) {
        let mut counts = self
            .held_counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if count == 0 {
            counts.remove(&chat);
        } else {
            counts.insert(chat, count);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn held_record_events_for_test(&self, chat: Id) -> usize {
        self.held_counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&chat)
            .copied()
            .unwrap_or(0)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn record_events_notify(&self) -> &tokio::sync::Notify {
        &self.hold_notify
    }

    /// Registers the sink of one Chat's open voice session.
    pub(crate) fn register(self: &Arc<Self>, chat: Id, sink: VoiceSink) -> VoiceRegistration {
        let sink = Arc::new(sink);
        self.sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chat, Arc::clone(&sink));
        VoiceRegistration {
            chat,
            sink,
            sessions: Arc::clone(self),
        }
    }

    /// Returns the sink of one Chat's open voice session, when one listens.
    pub(crate) fn sink(&self, chat: Id) -> Option<Arc<VoiceSink>> {
        self.sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&chat)
            .cloned()
    }
}

/// Every shared handle a command handler can use.
///
/// The HTTP server and each Run pump hold this same plane. A Bot management
/// tool therefore calls the real command handlers instead of duplicating their
/// validation, locks, or event writes.
pub struct CommandPlane {
    #[doc(hidden)]
    pub store: Arc<ProjectedStore>,
    #[doc(hidden)]
    pub state: neha_record::state::SharedState,
    /// The Space's process-local runtime state: bound URL, Hosted Workspace
    /// roots, and Workspace reset marks.
    pub(crate) runtime: SharedRuntime,
    /// The Bot domain's process-local runtime state: Run tokens, resume
    /// markers, and managed process sessions.
    pub(crate) bot_runtime: neha_bot::runtime::SharedRuntime,
    /// Concrete in-process process managers shared with `ProcessSessions`.
    pub(crate) local_process_managers: Arc<crate::commands::bot_ports::SpaceProcessManagers>,
    pub(crate) closed: Arc<AtomicBool>,
    pub(crate) config: Arc<SpaceConfig>,
    /// The shared Model client, so Space-served web tools call the same
    /// adapter and outbound policy as Model requests.
    pub(crate) model: Arc<neha_model_client::ModelClient>,
    /// The per-Space File byte quota and its in-flight reservations.
    pub(crate) file_quota: Arc<FileQuota>,
    /// The path root of a process-local Hosted Computer; absent when a
    /// Supervisor supplies the Workspaces or the deployment keeps none.
    pub(crate) local_hosted: Option<LocalSandboxRoot>,
    pub(crate) blobs: Arc<Blobs>,
    pub(crate) secrets: Arc<Secrets>,
    /// The Space's external chat channels, shared with the live server so a
    /// management write clears the same in-memory target a command does.
    pub(crate) channels: Option<Arc<crate::channel::Channels>>,
    /// The shared lightweight read-only LLM helper.
    pub(crate) assist: crate::assist_llm::Assist,
    /// The command layer's in-memory cache of validated empty-Chat suggestions.
    pub(crate) suggestions: crate::commands::suggestions::SuggestionCache,
    /// The command layer's in-memory cache of validated digest summaries.
    pub(crate) digests: crate::commands::attention::DigestCache,
    /// The command layer's in-memory cache and single-flight slots for
    /// validated next-message suggestions.
    pub(crate) next_prompt: Arc<crate::commands::next_prompt::NextPromptCache>,
    #[doc(hidden)]
    pub identity: Identity,
    pub(crate) links: Arc<ComputerLinks>,
    /// The Space's SSH connections, one per SSH Computer.
    pub(crate) ssh: Arc<SshPool>,
    pub(crate) screens: Arc<Screens>,
    pub(crate) presence: Presence,
    pub(crate) pairings: tokio::sync::Mutex<PairingAttempts>,
    /// The command-plane locks, in the one global order.
    pub(crate) locks: Arc<Locks>,
    /// The deployment topology this Space runs under.
    ///
    /// A Local deployment runs on its Owner's own machine, so a Space with no
    /// Hosted sandbox may record that machine as the Owner's default Computer.
    pub(crate) deployment: DeploymentMode,
    pub(crate) worker_runtime: Option<Arc<WorkerRuntime>>,
    /// Bills worker-backed Hosted Computer sessions; absent when the Space runs
    /// no Workers (Local, or a deployment with Hosted Computers disabled).
    pub(crate) compute_meter: Option<Arc<crate::compute_meter::ComputeMeter>>,
    /// The Control Plane Hosted Compute policy seam, when a Hosting process
    /// owns this Space's billing configuration.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(crate) hosted_compute: Option<Arc<dyn HostedComputePricing>>,
    pub(crate) mcp_tools: McpToolsCache,
    pub(crate) runs: Arc<RunQueue>,
    pub(crate) expiry: Expiry,
    pub(crate) automation: Arc<AutomationControl>,
    pub(crate) events: broadcast::Sender<Arc<neha::record::Event>>,
    /// Broadcasts `(chat_id, thread_id)` whenever a deferred wake is scheduled,
    /// fired, or cancelled so both the Space wakeup timer and subscribed
    /// clients refresh immediately.
    pub(crate) deferred_wake_changes: broadcast::Sender<(Id, Option<Id>)>,
    pub(crate) fanout: Arc<FanoutRouter>,
    pub(crate) catalog: Arc<CatalogStore>,
    pub(crate) package_indexes: PackageIndexCache,
    pub(crate) signins: tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    pub(crate) oauth: OAuthClient,
    pub(crate) authority: Arc<dyn SessionAuthority>,
    pub(crate) directory: Arc<dyn SpaceDirectory>,
    pub(crate) space_id: String,
    /// Deployment hosted Models and Space credit accounting, when this Space
    /// runs under a Control Plane that hosts Models.
    pub(crate) models: Option<Arc<dyn DelegatedModels>>,
    /// The Control Plane's Deployment plugin settings seam, when this Space
    /// runs under a Hosting process.
    pub(crate) deployment_plugins: Option<Arc<dyn crate::seam::DeploymentPlugins>>,
    /// The Deployment's feature flag seam, when this Space runs under Hosting.
    pub(crate) deployment_flags: Option<Arc<dyn crate::seam::DeploymentFlags>>,
    /// Per-Space in-memory tracker for active in-flight Model call reservations.
    pub(crate) quota_reservations: Arc<neha_record::billing::QuotaReservations>,
    /// Per-Space in-memory flag for deferred Deployment usage debits.
    pub(crate) unsynced_deployment: Arc<neha_record::billing::UnsyncedDeploymentFlag>,
    /// The open voice conversations, one per Chat at most, whose Runs stream
    /// their reply text to the listener.
    pub(crate) voice: Arc<VoiceSessions>,
    /// Process-local message cap and per-IP rate limiter for 24-hour temporary
    /// Bot chat links.
    pub(crate) temp_chat: Arc<crate::commands::bot_temp_chat_link::TempChatGuard>,
    pub(crate) browser_host: String,
    pub(crate) public_url: Option<String>,
    /// The external HTTPS origin a Local Space also serves, when its operator
    /// configured a trusted TLS proxy in front of it.
    pub(crate) external_origin: Option<String>,
    /// The Space's Computer update distributor, when this Space can serve
    /// releases to its Local Computers.
    ///
    /// `None` in a Space without a distribution source (and in fixtures), so
    /// every remote update refuses with a clear reason instead of guessing.
    pub(crate) computer_updates: Option<Arc<crate::computer_updates::ComputerUpdates>>,
}

impl CommandPlane {
    /// Returns the Space's wall and monotonic clock.
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn neha::clock::Clock> {
        self.expiry.clock_ref()
    }

    /// Notifies the Space wakeup loop and subscribed clients that a deferred
    /// self-wake changed in `(chat, thread)`.
    pub(crate) fn notify_deferred_wake_changed(&self, chat: Id, thread: Option<Id>) {
        let _ = self.deferred_wake_changes.send((chat, thread));
    }

    /// Subscribes to live deferred-wake changes.
    pub(crate) fn deferred_wake_changes(&self) -> broadcast::Receiver<(Id, Option<Id>)> {
        self.deferred_wake_changes.subscribe()
    }

    /// Returns the Space's effective limits with the hot concurrency overrides
    /// and Operator ceilings applied.
    pub(crate) fn effective_limits(&self) -> neha::config::LimitsConfig {
        match self.state.read() {
            Ok(state) => self.automation.effective_limits(&state),
            Err(_) => self.automation.resolved_base_limits(),
        }
    }

    /// The effective per-Bot Main-lane run limit.
    pub(crate) fn effective_max_concurrent_runs_per_bot(&self) -> u32 {
        self.effective_limits().max_concurrent_runs_per_bot
    }

    /// Builds the shared Automation operation seam.
    pub(crate) fn automation_ops(&self) -> AutomationOps<'_> {
        AutomationOps {
            store: &self.store,
            state: &self.state,
            events: &self.events,
            runs: &self.runs,
            links: self.links.as_ref(),
            expiry: &self.expiry,
            control: &self.automation,
            server: Some(self),
            quota: Some(self),
        }
    }

    /// Builds the Bot-facing plane holder for this command plane.
    pub(crate) fn plane_holder(self: &Arc<Self>) -> Arc<neha_bot::ports::PlaneHolder> {
        crate::commands::bot_ports::plane_holder(self)
    }

    /// Returns where this Space's Hosted Computers run.
    pub(crate) fn hosted_backend(&self) -> crate::computer::HostedBackend {
        crate::computer::HostedBackend::of_runtime(
            self.worker_runtime.is_some(),
            self.local_hosted.is_some(),
        )
    }

    /// Returns the managed process sessions this process knows about.
    #[must_use]
    pub(crate) fn process_sessions(&self) -> Arc<neha_bot::process_sessions::ProcessSessions> {
        Arc::clone(
            &self
                .bot_runtime
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .process_sessions,
        )
    }

    /// Returns the concrete in-process manager for one Computer, initializing
    /// it through [`ProcessSessions::manager`] if needed so event attachment
    /// and generation ids stay in lockstep.
    #[must_use]
    pub(crate) fn local_process_manager(&self, computer: Id) -> Arc<neha_computer::ProcessManager> {
        let _ = self.process_sessions().manager(computer);
        self.local_process_managers
            .get(computer)
            .expect("the Space injects its process manager factory")
    }

    /// Returns the concrete in-process manager for one Computer, when created.
    #[must_use]
    pub(crate) fn local_process_manager_if_any(
        &self,
        computer: Id,
    ) -> Option<Arc<neha_computer::ProcessManager>> {
        self.local_process_managers.get(computer)
    }

    /// Returns whether the owning Space has stopped accepting work.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the effective deployment feature flag ruleset for this Space.
    #[must_use]
    pub(crate) fn effective_flags(&self) -> Arc<neha::flags::FlagRuleSet> {
        crate::seam::effective_flag_ruleset(self.deployment_flags.as_ref(), &self.config)
    }

    /// Returns whether one deployment/ops feature flag is currently enabled.
    #[must_use]
    pub(crate) fn flag_enabled(&self, flag: neha::flags::FeatureFlag) -> bool {
        self.effective_flags()
            .is_enabled(flag, neha::flags::LabsOverride::default())
    }

    /// Returns whether this Space is a personal Local deployment.
    ///
    /// The answer is the same one `space_info` reports, so the management
    /// prompt and the `space_info` tool never disagree about `solo_local`.
    pub(crate) fn solo_local(&self) -> bool {
        self.state
            .read()
            .is_ok_and(|state| crate::commands::authority::is_solo_local(self.deployment, &state))
    }

    /// Returns whether a local Account still belongs to this delegated Space.
    pub(crate) async fn delegated_member_active(&self, account: Id) -> Result<bool, ApiError> {
        member_active(
            &self.identity,
            self.authority.as_ref(),
            &self.space_id,
            account,
        )
        .await
    }

    /// Counts what leaving disposes, without naming any private resource.
    #[doc(hidden)]
    pub async fn departure_impact(&self, account: Id) -> Result<DepartureImpact, ApiError> {
        let mut tally = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            crate::space_backend::DeparturePageTally::new(&state, account)
        };
        let reader = self.store.reader();
        crate::space_backend::tally_owned_departure_pages(&reader, account, &mut tally)
            .await
            .map_err(crate::commands::store_error)?;
        let (mut impact, containers) = {
            let state = self
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            (
                tally.finish(&state),
                crate::space_backend::departure_orphan_task_containers(&state, account),
            )
        };
        impact.open_tasks_to_cancel = Some(
            crate::space_backend::count_departing_tasks_to_cancel(&reader, &containers, account)
                .await
                .map_err(crate::commands::store_error)?,
        );
        Ok(impact)
    }

    /// Stops every Run that acts for one Account or uses one of its Bots.
    ///
    /// This is the shared entry for a cluster Account freeze, a session
    /// revocation, and a departure cleanup. Those callers run in control
    /// request and retry tasks that entered no root, so the entry seeds one
    /// before the stop takes the Bots' admits and gates.
    pub(crate) async fn stop_account_runs(&self, account: Id) -> Result<Vec<Id>, ApiError> {
        crate::commands::command_root(async {
            let context = self.dispatch_context(Id::new());
            crate::commands::member_leave::stop_account_runs(&context, account).await
        })
        .await
    }

    /// Decides what one finished Subagent implies for delivery in its Thread.
    ///
    /// The delivery queue holds the Bot's gate when it calls this, so the
    /// decision and the write it implies see the same record. The method takes
    /// no gate the caller holds and starts no scheduler; the caller releases the
    /// gate before it wakes a pump.
    pub(crate) async fn delivery_decision_locked(
        &self,
        bot: Id,
        child: &neha_record::state::RunView,
    ) -> Result<super::board::DeliveryDecision, ApiError> {
        super::board::delivery_decision_locked(self, bot, child).await
    }

    /// Builds the full dispatch context one command uses for a connection.
    pub(crate) fn dispatch_context(&self, connection: Id) -> CommandContext<'_> {
        self.dispatch_context_builder(connection).build()
    }

    /// Starts building the full dispatch context one command uses for a connection.
    pub(crate) fn dispatch_context_builder(&self, connection: Id) -> CommandContextBuilder<'_> {
        CommandContext::builder(self, connection)
    }

    /// Returns the shared command core for work already running inside this
    /// plane, such as a Run recording a Card, without synthesizing a dispatch
    /// facade.
    pub(crate) fn core(&self) -> crate::commands::Core<'_> {
        crate::commands::Core {
            store: &self.store,
            state: &self.state,
            locks: &self.locks,
            config: &self.config,
            identity: &self.identity,
            runs: &self.runs,
            expiry: self.expiry.clone(),
            deployment: self.deployment,
            space_id: &self.space_id,
            automation: &self.automation,
            deferred_wake_changes: &self.deferred_wake_changes,
        }
    }

    /// Returns the parsed Space identifier and Deployment Models seam, when
    /// this Space runs under a Control Plane that hosts Models.
    pub(crate) fn delegated_models(&self) -> Option<(Id, &Arc<dyn DelegatedModels>)> {
        Some((self.space_id.parse::<Id>().ok()?, self.models.as_ref()?))
    }

    /// Returns the handles Auto review Model resolution reads.
    pub(crate) fn review_source(&self) -> crate::commands::bot_ports::ReviewSource<'_> {
        crate::commands::bot_ports::ReviewSource {
            state: &self.state,
            approvals: &self.config.approvals,
            secrets: &self.secrets,
            store: self.store.as_ref(),
            identity: &self.identity,
            deployment: self.delegated_models(),
            catalog: Some(self.catalog.as_ref()),
        }
    }

    /// The handles one lightweight assist call reads besides its prompt.
    pub(crate) fn assist_deps(&self) -> crate::assist_llm::AssistDeps<'_> {
        crate::assist_llm::AssistDeps {
            source: self.review_source(),
            space_id: &self.space_id,
            expiry: &self.expiry,
            reservations: &self.quota_reservations,
            unsynced_deployment: &self.unsynced_deployment,
            worker: self.worker_runtime.as_ref(),
        }
    }

    /// Runs the shared lightweight assist helper for `acting`.
    pub(crate) async fn assist_complete(
        &self,
        acting: Id,
        prompt: crate::assist_llm::AssistPrompt,
    ) -> Option<String> {
        self.assist
            .complete(&self.assist_deps(), acting, prompt)
            .await
    }

    /// Reads the Deployment's current plugin settings and OAuth clients.
    ///
    /// Falls back to this Space's startup configuration when no Control Plane
    /// seam is installed.
    pub(crate) async fn deployment_plugins(
        &self,
    ) -> Result<crate::seam::DeploymentPluginSnapshot, ApiError> {
        crate::seam::deployment_plugin_snapshot(self.deployment_plugins.as_ref(), &self.config)
            .await
    }

    /// Rebuilds the acting Account from the authoritative projection.
    pub(crate) fn acting_account(&self, acting: Id) -> Result<Account, ApiError> {
        let state = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let user = state
            .users
            .get(&acting)
            .ok_or_else(|| ApiError::not_found("no such User"))?;
        Ok(Account {
            id: user.id,
            display_name: user.display_name.clone(),
            is_admin: user.is_admin(),
            role: user.role,
        })
    }

    /// Returns the origin the browser client uses for this Space.
    pub(crate) fn browser_origin(&self) -> String {
        if let Some(public_url) = &self.public_url {
            return public_url.clone();
        }
        let port = self
            .runtime
            .lock()
            .ok()
            .and_then(|runtime| runtime.url.clone())
            .and_then(|url| reqwest::Url::parse(&url).ok())
            .and_then(|url| url.port());
        match port {
            Some(port) => format!("http://{}:{port}", self.browser_host),
            None => format!("http://{}", self.browser_host),
        }
    }

    /// Dispatches one idle Auto update for a Local Computer.
    ///
    /// The scheduler runs outside any client connection, so the shared plane
    /// builds the command context here instead of the Computer domain doing it.
    pub(crate) async fn apply_computer_auto_update(&self, computer: Id) -> Result<(), ApiError> {
        let context = self.dispatch_context(Id::new());
        crate::commands::computers::apply_update(&context.computers_env(), computer)
            .await
            .map(|_| ())
    }
}
