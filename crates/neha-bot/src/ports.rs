//! The narrow ports the Bot runtime uses for its delivery, Model, Computer,
//! quota, and Run-execution capabilities.
//!
//! The Bot domain owns the Traits; `neha-space`'s `commands` layer implements
//! them over the Space's Model adapter, Computer links, quotas, event fanout,
//! and Run execution. [`PlaneHolder`] is the owned bundle one Run pump and its
//! [`RunDeps`](crate::run::RunDeps) carry; `commands` builds one from its
//! `CommandPlane`, and the Bot code sees only these domain handles.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::billing::UsageMeter;
use neha::computer::Picture;
use neha::flags::{FeatureFlag, RunFlags};
use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{Event, SshComputerConfig};
use neha::surface::{ProviderProtocol, Thinking};
use neha::time::Timestamp;
use neha::usage::ProviderScope;
use tokio::sync::broadcast;

use crate::automation::AutomationControl;
use crate::expiry::Expiry;
use crate::process_sessions::ProcessSessions;
use crate::run::Finished;
use crate::run::PendingRun;
use crate::run::auto_review::{ReviewResolution, ReviewTarget};
use crate::run::ssh_plan::{SshCreatePlan, SshCreateTarget};
use crate::runtime::SharedRuntime;
use neha_record::locks::{LockGuard, Locks};
use neha_record::state::{
    AutomationView, BotView, ModelView, ProviderView, RunView, SharedState, StateRef,
};
use neha_record::store::{ProjectedStore, RecordBackend};

/// Where pictures and files are stored for the record to name.
pub trait BotBlobPort: Send + Sync {
    /// Reads the bytes stored under one SHA-256 digest.
    fn get<'a>(&'a self, digest: &'a str) -> BoxFuture<'a, Result<Vec<u8>, String>>;
    /// Stores bytes under their SHA-256 digest and returns that digest.
    fn put_slice<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<String, String>>;
    /// Returns the standard vision picture for the bytes stored under one
    /// SHA-256 digest, or `None` when the bytes are not a supported image or
    /// could not be standardized. A missing picture never fails a Run.
    fn vision_picture<'a>(&'a self, sha256: &'a str) -> BoxFuture<'a, Option<Picture>> {
        let _ = sha256;
        Box::pin(async { None })
    }
}

/// The Space's sealed credentials, as the Bot runtime needs them.
pub trait BotSecrets: neha_vault::VaultSealer + Send + Sync {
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
pub trait BotProcessManager: Send + Sync {
    /// Subscribes to the manager's session events.
    fn attach_events(&self) -> tokio::sync::mpsc::UnboundedReceiver<neha::computer::SessionEvent>;
    /// Reclaims the exited background sessions whose retention ran out.
    fn reclaim_expired_background(&self) -> usize;
    /// Ends the background sessions one owner scope names.
    fn stop_scope(&self, bot: &str, owner_key: Option<&str>, session: Option<&str>);
    /// Reads one background session's coding conversation turn.
    ///
    /// `Ok(None)` means this manager's Computer does not run the session as a
    /// recognized coding agent, or a test implementation that keeps no
    /// conversation. A manager that holds no such session answers `Err`.
    fn conversation<'a>(
        &'a self,
        bot: &'a str,
        owner_key: &'a str,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<neha::coding_conversation::CodingConversationTurn>, String>>
    {
        let _ = (bot, owner_key, session);
        Box::pin(async { Ok(None) })
    }
}

/// Builds the process manager of one local Computer.
pub trait BotProcessManagerFactory: Send + Sync {
    /// Builds one manager for `computer` whose session ids start with `scope`.
    fn new_manager(&self, computer: Id, scope: String) -> Arc<dyn BotProcessManager>;
}

/// The default factory used where no app adapter injected a real manager.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopManagerFactory;

impl BotProcessManagerFactory for NoopManagerFactory {
    fn new_manager(&self, _computer: Id, _scope: String) -> Arc<dyn BotProcessManager> {
        Arc::new(NoopProcessManager::default())
    }
}

/// A process manager that owns no process, for domain tests.
#[derive(Default)]
pub struct NoopProcessManager {
    events:
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<neha::computer::SessionEvent>>>,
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

/// The delivery decision one finished Subagent implies for its Thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotDeliveryDecision {
    /// Use the ordinary Thread delivery rule; active Runs listed in
    /// `excluded_runs` belong to an exclusive lane on the same Thread and must
    /// not suppress this child's delivery.
    Ordinary { excluded_runs: Vec<Id> },
    /// Queue one delivery Run continuing `parent`.
    Continue { parent: Id },
    /// Nothing to queue now: the owning lane is not ready, or this result is stale.
    Wait,
    /// The exhausted wake-up budget settled the owning work; schedule this
    /// container once the caller releases the Bot's gate.
    Settled { chat: Id },
}

/// Identifies one Run whose authorizing User request Message the host should
/// verify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunOriginCheck {
    /// The Run being reviewed.
    pub run: Id,
    /// The Run's recorded origin (`BoardTask`, `ProcessEvent`, etc.).
    pub origin: neha::record::RunOrigin,
    /// The Run's recorded parent Run when this Run continues or wakes under one.
    pub parent_run: Option<Id>,
    /// The Conversation the Run works in.
    pub chat: Id,
    /// The Thread within `chat` (`run.thread_id.unwrap_or(run.message)`).
    pub thread: Id,
    /// The Run's anchor Message (`run.message`).
    pub anchor_message: Id,
}

/// Where a Run's authorizing User request Message lives, once verified by the
/// host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOriginMessage {
    /// The authorizing Message lives in the Run's own Conversation at this
    /// Message ID and must pass the same-Conversation author check.
    Direct(Id),
    /// The authorizing Message was routed from an external origin Message
    /// (which may live in another Conversation) and must pass the acting User
    /// author check by ID.
    Override(Id),
    /// The Run's binding or origin could not be verified; callers must fail
    /// closed and refuse to authorize from the Run's text.
    Unverifiable,
}

/// The live Computer channels and SSH capabilities a Run works with.
pub trait BotLinksPort: Send + Sync {
    /// Returns whether a Computer currently has a live channel.
    fn online(&self, computer: Id) -> bool;
    /// Subscribes to Computer online/offline changes, when this port
    /// publishes them.
    ///
    /// A pump waiting for a Local Computer to reconnect wakes as soon as the
    /// channel comes online. Ports that do not publish a change stream return
    /// `None`; the waiter then skips the reconnect wait instead of sleeping
    /// until the deadline.
    fn online_changes(&self) -> Option<broadcast::Receiver<Id>> {
        None
    }
    /// Returns the path style a Computer's workspace uses.
    fn path_style(&self, computer: Id) -> PathStyle;
    /// Returns the path style a Computer's handshake declared, when this Space
    /// process has observed one.
    fn declared_path_style(&self, computer: Id) -> Option<PathStyle> {
        let _ = computer;
        None
    }
    /// Returns the Local Computer working directory a Run pinned when it
    /// started, while this Space process still knows it.
    ///
    /// A Run's actions keep the directory pinned at its start, so a prompt or
    /// approval card rebuilt mid-Run names that same directory.
    fn run_workspace(&self, run: Id, computer: Id) -> Option<String> {
        let _ = (run, computer);
        None
    }
    /// Returns the working directory a Computer reported when it last greeted
    /// this Space process.
    fn reported_workspace(&self, computer: Id) -> Option<String> {
        let _ = computer;
        None
    }
    /// Returns the managed office Python interpreter a Local Computer's
    /// greeting reported and the Host accepts, cached across transient
    /// disconnects until a newer greeting or metadata removal.
    ///
    /// Only a Local Computer can report one; a Hosted, SSH, never-handshaked,
    /// or older Computer returns `None`.
    fn local_office_python(&self, computer: Id) -> Option<String> {
        let _ = computer;
        None
    }
    /// Returns whether this Space runs Worker-backed Hosted Computers.
    fn hosted_workers(&self) -> bool;
    /// Returns the channel version a Computer last reported.
    fn channel_version(&self, computer: Id) -> Option<u32>;
    /// Returns whether a live Computer's channel supports one named capability.
    ///
    /// Implementations that track negotiated channel capabilities override
    /// this; the default derives capabilities from `channel_version` so test
    /// doubles that only set a version stay consistent.
    fn has_capability(&self, computer: Id, capability: &str) -> bool {
        self.channel_version(computer).is_some_and(|version| {
            neha::computer::ChannelCapabilities::from_negotiated(version, &[]).supports(capability)
        })
    }
    /// Returns whether the Computer last declared support for the file edit
    /// window capability (`edit_file` and `read_file` `offset`/`limit`).
    ///
    /// `Some` answers from a live channel or a cached handshake so a transient
    /// Local Computer disconnect does not change the offered tool schemas;
    /// `None` means no handshake was ever observed and callers keep their
    /// original default.
    ///
    /// The default implementation derives the answer from `channel_version`
    /// alone; a host whose live channel can be online without a reported
    /// version overrides it (the Space port does, preserving the old
    /// `online || channel_version.is_some()` behavior).
    fn supports_file_edit_window(&self, computer: Id) -> Option<bool> {
        self.channel_version(computer)
            .map(|_| self.has_capability(computer, neha::computer::FILE_EDIT_WINDOW_CAPABILITY))
    }
    /// Returns how a Local Computer's update state compares with this Space.
    ///
    /// A live channel, maintenance connection, or recorded rejection answers;
    /// an offline machine with neither answers `None`.
    fn computer_update_status(&self, computer: Id) -> Option<neha::computer::ComputerUpdateStatus> {
        let _ = computer;
        None
    }
    /// Returns how a Local Computer can receive an update, when known.
    fn computer_update_capability(
        &self,
        computer: Id,
    ) -> Option<neha::computer::ComputerUpdateCapability> {
        let _ = computer;
        None
    }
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
    /// Reads one background session's coding conversation turn on its Computer.
    ///
    /// `Ok(None)` means the Computer is too old to answer the conversation
    /// view or the session does not run a recognized coding agent. A Computer
    /// that is disconnected or refuses the read answers `Err`.
    fn process_conversation<'a>(
        &'a self,
        computer: Id,
        bot: Id,
        owner_key: &'a str,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<neha::coding_conversation::CodingConversationTurn>, String>>
    {
        let _ = (computer, bot, owner_key, session);
        Box::pin(async { Ok(None) })
    }
    /// Returns the origin a Local Computer's daemon reaches.
    fn origin(&self, computer: Id) -> Option<String>;
    /// Returns the public Host a daemon's bot environment carries.
    fn public_host(&self) -> Option<String>;
    /// Returns the origin a worker-backed Hosted Computer's daemon reaches
    /// when the deployment configures one (`NEHA_BOT_SPACE_URL`).
    fn worker_space_url(&self) -> Option<String> {
        None
    }
    /// Returns whether a Computer offers screen tools of the given kind.
    fn offers_screen(&self, computer: Id, kind: &str) -> bool;
    /// Returns whether a Computer offers app control to the acting User.
    ///
    /// Receives the already-borrowed Space [`neha_record::state::State`] so
    /// implementations can check user-scoped Labs overrides without re-entering
    /// the state lock.
    fn offers_apps(
        &self,
        state: &neha_record::state::State,
        computer: &neha_record::state::ComputerView,
        acting: Id,
    ) -> bool;
    /// Returns whether a Local Computer has an application-control driver.
    ///
    /// A driver can be present while the operating system still withholds its
    /// permission; the tool surface follows the driver so the Model can reach
    /// the in-conversation permission guide instead of never seeing the tools.
    fn has_app_driver(&self, computer: Id) -> bool {
        let _ = computer;
        false
    }
    /// Returns whether one operating-system permission is granted.
    ///
    /// `None` means this Space has no observation for the Computer; callers
    /// fail closed and treat it as not granted.
    fn permission_granted(&self, computer: Id, kind: &str) -> Option<bool> {
        let _ = (computer, kind);
        None
    }
    /// Returns the operating system a Computer's channel declared, spelled as
    /// its wire name (`"macos"`, `"windows"`, or `"linux"`).
    ///
    /// The Bot crate stays free of the Computer I/O adapter, so the small
    /// spelling crosses the seam instead of that crate's enum.
    fn platform_os(&self, computer: Id) -> Option<&'static str> {
        let _ = computer;
        None
    }
    /// Resolves the real application and window one app tool call targets.
    ///
    /// Returns `None` when the live handle metadata does not know the call's
    /// application; callers then fall back to a handle-free generic label.
    fn resolve_app_target(
        &self,
        computer: Id,
        bot: Id,
        arguments: &serde_json::Value,
    ) -> Option<neha::computer::ResolvedAppTarget> {
        let _ = (computer, bot, arguments);
        None
    }
    /// Returns whether a Local Computer supports local screen control.
    fn supports_local_control(&self, computer: Id) -> bool;
    /// Returns whether the Computer's daemon accepts target-based app scrolls.
    fn supports_app_scroll_target(&self, computer: Id) -> bool {
        let _ = computer;
        false
    }
    /// Returns whether the Space holds this Computer out for a Workspace reset.
    ///
    /// The reset mark is process-local Space state: a reset holds every Run
    /// on its Computer until the Workspace is ready again.
    fn computer_resetting(&self, computer: Id) -> bool;
    /// Returns the Computer-local MCP servers a Computer's greeting reported.
    ///
    /// The greeting names only each server's name, state, and known tool
    /// count; commands, arguments, and environment stay on the machine.
    fn mcp_servers(&self, computer: Id) -> Vec<neha::computer::McpServerInfo> {
        let _ = computer;
        Vec::new()
    }
    /// Whether the acting User may use one Computer's local MCP servers.
    ///
    /// Only the Computer's owner may, and only while its channel is live and
    /// speaks the Computer MCP version. An SSH Computer runs no local daemon.
    fn offers_computer_mcp(&self, computer: &neha_record::state::ComputerView, acting: Id) -> bool {
        let _ = (computer, acting);
        false
    }
    /// Lists one configured Computer-local MCP server's tools.
    fn mcp_list<'a>(
        &'a self,
        computer: Id,
        server: &'a str,
    ) -> BoxFuture<'a, Result<Vec<neha::computer::McpToolInfo>, String>> {
        let _ = (computer, server);
        Box::pin(async { Err("Computer MCP is not available".to_owned()) })
    }
    /// Returns the tools last listed for one Computer MCP server, when cached.
    fn mcp_cached_tools(
        &self,
        computer: Id,
        server: &str,
    ) -> Option<Vec<neha::computer::McpToolInfo>> {
        let _ = (computer, server);
        None
    }
    /// Returns whether automatic discovery skips one server after a failure.
    fn mcp_discovery_in_cooldown(&self, computer: Id, server: &str) -> bool {
        let _ = (computer, server);
        false
    }
    /// Records one successful Computer MCP tool-list answer.
    fn mcp_note_tools(&self, computer: Id, server: &str, tools: &[neha::computer::McpToolInfo]) {
        let _ = (computer, server, tools);
    }
    /// Records one failed automatic Computer MCP discovery for its cooldown.
    fn mcp_note_discovery_failure(&self, computer: Id, server: &str) {
        let _ = (computer, server);
    }
    /// Returns how long automatic Computer MCP discovery waits for a cold
    /// server before moving it to background warm-up.
    fn mcp_discovery_budget(&self) -> Duration {
        neha::computer::COMPUTER_MCP_DISCOVERY_BUDGET
    }
    /// Starts one background cold start for a server that missed the short
    /// automatic discovery budget.
    fn mcp_warm_list(&self, computer: Id, server: &str) {
        let _ = (computer, server);
    }
    /// Calls one tool of a configured Computer-local MCP server.
    fn mcp_call<'a>(
        &'a self,
        computer: Id,
        bot: Id,
        server: &'a str,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> BoxFuture<'a, Result<neha::computer::McpToolResult, String>> {
        let _ = (computer, bot, server, tool, arguments);
        Box::pin(async { Err("Computer MCP is not available".to_owned()) })
    }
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

    /// Decodes one stored JPEG into a Picture without blocking the caller's
    /// async worker when the implementation can move the decode off it.
    ///
    /// The default runs the synchronous decode in place; a host that owns a
    /// blocking pool overrides it. Validation and the returned picture are
    /// identical either way.
    fn picture_from_jpeg_off_thread<'a>(
        &'a self,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Option<Picture>> {
        Box::pin(async move { self.picture_from_jpeg(bytes) })
    }

    /// Classifies one Run's Hosted Home Computer for its prompt.
    ///
    /// A host with a live Worker runtime reports `Queued` or `Busy` while the
    /// Worker waits in the capacity queue or a recent start was refused; every
    /// other host and Run stays `Available`. The default keeps that state
    /// `Available` for test doubles and hosts without a Worker queue.
    fn hosted_computer_availability(
        &self,
        state: StateRef<'_>,
        run: &RunView,
    ) -> crate::run::HostedComputerAvailability {
        let _ = (state, run);
        crate::run::HostedComputerAvailability::Available
    }

    /// Returns the most recently reported IANA time zone for one User, when
    /// the host remembers a live or recent session.
    ///
    /// Background process wakes have no live Run to inherit their history
    /// time notes from; this lets them keep the User's own zone.
    fn latest_session_time_zone(&self, user: Id) -> Option<String> {
        let _ = user;
        None
    }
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
    /// Decides what one finished Subagent implies for delivery in its Thread.
    ///
    /// Runs under the Bot's `gate`, so implementations must take no `admit` or
    /// `gate` lock and schedule nothing while answering.
    fn delivery_decision<'a>(
        &'a self,
        bot: Id,
        child: &'a RunView,
    ) -> BoxFuture<'a, Result<BotDeliveryDecision, crate::error::BotError>>;
    /// Returns whether an ending main Run still owns pending child work
    /// (an active child Run or an undelivered child result) under an active
    /// claim, so its completion must leave that claim open.
    ///
    /// Runs under the Bot's `gate`, so implementations must take no `admit` or
    /// `gate` lock while answering.
    fn has_pending_claim_work<'a>(
        &'a self,
        run: Id,
    ) -> BoxFuture<'a, Result<bool, crate::error::BotError>>;
    /// Verifies where a Run's authorizing User request Message lives.
    ///
    /// Hosts that bind Runs to external work items check whether the active
    /// binding matches `check` and return:
    /// - [`RunOriginMessage::Override`] when the work item originated from
    ///   another Message (which may live in another Conversation),
    /// - [`RunOriginMessage::Direct`] when the authorizing Message lives in
    ///   `check.chat` at the returned Message ID (including `check.anchor_message`
    ///   when an optional-binding origin such as `ProcessEvent` is unbound),
    /// - [`RunOriginMessage::Unverifiable`] when a strictly-bound origin such
    ///   as `BoardTask` has a missing, stale, or moved binding.
    fn verify_run_origin_message<'a>(
        &'a self,
        check: RunOriginCheck,
    ) -> BoxFuture<'a, Result<RunOriginMessage, crate::error::BotError>>;
    /// Returns whether one local Account still belongs to its delegated Space.
    fn delegated_member_active<'a>(
        &'a self,
        account: Id,
    ) -> BoxFuture<'a, Result<bool, crate::error::BotError>>;
    /// Admits one Bot-originated write by its acting Member.
    fn admit_write<'a>(
        &'a self,
        acting: Id,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), crate::error::BotError>>;
    /// Claims the ready Board Tasks one Container settlement unlocks.
    fn schedule_container<'a>(&'a self, chat: Id) -> BoxFuture<'a, Result<Vec<Id>, String>>;
    /// Offers one Bot with nothing left to run the Ready Tasks it may claim
    /// in any container.
    fn schedule_for_bot<'a>(&'a self, bot: Id) -> BoxFuture<'a, Result<Vec<Id>, String>>;
    /// Re-evaluates bound Board Tasks in `(chat, thread)` after a background
    /// process ended or was removed without queuing a wake Run.
    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> BoxFuture<'a, Result<(), String>> {
        let _ = (chat, thread);
        Box::pin(async { Ok(()) })
    }
    /// Returns whether one Computer's Workspace is resetting, or the host
    /// cannot tell; a host that cannot read its runtime keeps Runs off the
    /// Computer.
    fn computer_resetting(&self, computer: Id) -> bool;
    /// Preflights one remote MCP URL install for one Bot.
    ///
    /// `acting` must be a Space Admin owning `bot`; `url` is the exact
    /// conversation URL and `name` an optional Plugin slug override. The host
    /// checks deployment policy, normalizes the name, triages the installed
    /// Plugin, probes the endpoint, and builds the card summary. `Ok(None)`
    /// means the Plugin is already installed, enabled, and bound to `bot`, so
    /// the call stays read-only; `Ok(Some((plan, summary)))` asks the User to
    /// confirm one install or binding. The default fails closed.
    fn preflight_mcp_url_install<'a>(
        &'a self,
        acting: Id,
        bot: Id,
        url: &'a str,
        name: Option<&'a str>,
    ) -> BoxFuture<
        'a,
        Result<Option<(neha::record::PinnedMcpUrlApproval, String)>, crate::error::BotError>,
    > {
        let _ = (acting, bot, url, name);
        Box::pin(async {
            Err(crate::error::BotError::unavailable(
                "this Space cannot install a remote MCP URL",
            ))
        })
    }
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
        model_free: bool,
        acting: Id,
        now: Timestamp,
        in_group: bool,
    ) -> BoxFuture<'a, Result<(), crate::error::BotError>>;
    /// Checks one Automation firing's Model quota.
    ///
    /// Returns `Some(detail)` when the firing must skip as quota-exceeded.
    fn automation_quota_refusal<'a>(
        &'a self,
        state: StateRef<'a>,
        work: &'a AutomationView,
        in_group: bool,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<String>>;
}

/// The provider-neutral Model call one step or private compaction makes.
pub struct PrivateModelCall<'a> {
    /// The Run this call belongs to, for attribution.
    pub run: Id,
    /// The Chat whose open voice conversation, if any, receives this call's
    /// text deltas as they stream.
    ///
    /// Only a Run's conversational step names its Chat. A private call that
    /// must never be spoken — compaction — names none, so the Space finds no
    /// voice sink for it and the Provider request stays byte-for-byte what it
    /// was.
    pub chat: Option<Id>,
    /// The Provider endpoint.
    pub base_url: &'a str,
    /// The unsealed Provider API key.
    pub api_key: &'a str,
    /// The Model name.
    pub model: &'a str,
    /// The Provider identifier.
    pub provider: &'a str,
    /// The catalog vendor the Provider came from, or the vendor whose metadata
    /// its custom Models inherit. The Model adapter reads it to decide which
    /// vendor-native web search shape the endpoint understands.
    pub vendor: Option<&'a str>,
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
    /// The in-flight abort checked while a Provider attempt streams.
    pub abort: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
    /// The cancellation channel behind `abort`, when the call has one.
    ///
    /// The Model client wakes an in-flight attempt as soon as this channel
    /// changes instead of waiting for its guard poll; `abort` stays
    /// authoritative for the outcome.
    pub abort_watch: Option<tokio::sync::watch::Receiver<bool>>,
    /// Set to `true` as soon as the in-flight attempt streams any non-empty
    /// visible reply text, and reset to `false` if the client retries the
    /// attempt. Used by Pre-Text Steer preemption to avoid interrupting an
    /// attempt that has already begun emitting reply text.
    pub visible_text_seen: Option<Arc<AtomicBool>>,
    /// Called for each Provider attempt that answered HTTP 429, before the
    /// client retries or returns the failure. Subagent calls use it to shrink
    /// their `(space, provider)` dispatch quota.
    pub on_rate_limit: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Called once per Provider attempt when the first streaming content
    /// delta (text, thinking, or tool call) arrives. Subagent calls use it to
    /// open the Leader warmup gate without waiting for visible text.
    pub on_first_stream_delta: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The usage meter that gates and bills the call.
    pub meter: Option<Arc<dyn UsageMeter>>,
}

/// The web tools one Run was planned to receive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunWebSearchPlan {
    /// The vendor-native web tools every Model step enables, when any.
    pub native_web_search: Option<neha::model::NativeWebSearchSpec>,
    /// Whether the built-in `web_search` tool is offered.
    pub offer_web_search: bool,
    /// Whether the built-in `web_fetch` tool is offered.
    pub offer_web_fetch: bool,
    /// Structured reason why live web search is unavailable for this Run
    /// (when web search is not explicitly turned off), so the prompt builder
    /// renders role- and capability-scoped guidance in one place.
    pub unavailable: Option<neha::model::WebSearchUnavailable>,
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
    /// The web tools this Run was planned to receive.
    pub web_search: RunWebSearchPlan,
}

/// The Provider, Model, and Conversation one Run's per-step web routing reads.
///
/// The loop re-plans the web tools before every Model step; this handle is
/// what the Run recorder carries so it can ask the Model port for the current
/// plan without naming the command plane.
#[derive(Clone, Debug)]
pub struct RunWebSearchRefresh {
    /// The Provider the Run calls.
    pub provider: ProviderView,
    /// The Model the Run calls.
    pub model: ModelView,
    /// The Chat the Run works in.
    pub chat: Id,
    /// The acting User.
    pub acting: Id,
}

/// The Model adapter a Run and its Auto review call.
pub trait BotModelPort: Send + Sync {
    /// Runs one Model call through the loop's provider-neutral seam.
    fn complete<'a>(
        &'a self,
        call: &'a PrivateModelCall<'a>,
        request: neha_loop::ModelRequest,
    ) -> BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>>;
    /// Discards any streamed text buffered by a live voice sink for this Run
    /// when the loop rejects a reply (e.g., silent-nudge retry) and retries.
    fn restart_voice_stream(&self, _chat: Id, _run: Id) {}
    /// Resolves Auto review's effective Model and callable target.
    fn resolve_review<'a>(&'a self, acting: Id) -> BoxFuture<'a, ReviewResolution>;
    /// Sends one Auto review request and returns its reply text.
    #[allow(clippy::too_many_arguments)]
    fn review_chat<'a>(
        &'a self,
        target: &'a ReviewTarget,
        run: Id,
        system: &'a str,
        user: &'a str,
        max_output: u32,
        draining: &'a (dyn Fn() -> Result<(), String> + Send + Sync),
        meter: Option<&'a dyn UsageMeter>,
    ) -> BoxFuture<'a, Result<String, crate::run::auto_review::ReviewFailureKind>>;
    /// Resolves the Model, Provider, key, and thinking a Run starts with.
    fn resolve_run_model<'a>(
        &'a self,
        store: Option<&'a dyn RecordBackend>,
        state: StateRef<'a>,
        bot: &'a BotView,
        chat: Id,
        acting: Id,
        default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> BoxFuture<'a, Result<ResolvedRunModel, crate::error::BotError>>;

    /// Re-plans the web tools one Model step offers from the current state.
    ///
    /// The loop asks before every step, so a native-field refusal or a
    /// client-search cooldown changes the next request. `None` keeps the plan
    /// the Run started with; a Model port without a Space routing answers
    /// `None`, which leaves the tool table untouched.
    fn refresh_run_web_search<'a>(
        &'a self,
        state: StateRef<'a>,
        provider: &'a ProviderView,
        model: &'a ModelView,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'a, Option<RunWebSearchPlan>> {
        let _ = (state, provider, model, chat, acting);
        Box::pin(async { None })
    }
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
        recovered_at_control_request: bool,
    ) -> BoxFuture<'a, Result<Finished, crate::error::BotError>>;
}

/// Feature flag port exposed to the Bot domain.
///
/// The Bot runtime captures a frozen [`RunFlags`] snapshot at Run start so
/// behavioral flags stay consistent across Steps without coupling `neha-bot`
/// to Space configuration or Deployment seams.
pub trait BotFlagsPort: Send + Sync {
    /// Captures a frozen flag snapshot for a Run acting on behalf of `acting`.
    fn snapshot_run_flags(&self, acting: Id) -> RunFlags;

    /// Checks one flag live for `acting`.
    fn is_enabled(&self, flag: FeatureFlag, acting: Id) -> bool {
        self.snapshot_run_flags(acting).is_enabled(flag)
    }
}

/// Default flag port returning compiled defaults, for domain unit tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopBotFlagsPort;

impl BotFlagsPort for NoopBotFlagsPort {
    fn snapshot_run_flags(&self, _acting: Id) -> RunFlags {
        RunFlags::compiled_defaults()
    }
}

/// The domain handles and ports one Run pump and its Run logs share.
///
/// `commands` builds this from its `CommandPlane`; the Bot code never names
/// the command plane or the server.
pub struct PlaneHolder {
    /// The Space's record.
    pub store: Arc<ProjectedStore>,
    /// The in-process projection.
    pub state: SharedState,
    /// The live event stream.
    pub events: broadcast::Sender<Arc<Event>>,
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
    /// Automation limits and decision lock.
    pub automation: Arc<AutomationControl>,
    /// Set once the Space begins closing.
    pub closed: Arc<AtomicBool>,
    /// The Space's ephemeral runtime state.
    pub runtime: SharedRuntime,
    /// How long Auto review waits for one reviewer Model response.
    pub review_timeout: Duration,
    /// Whether this Space runs Hosted Computers in-process (no Worker runtime).
    pub in_process_hosted: bool,
    /// The live Computer channels.
    pub links: Arc<dyn BotLinksPort>,
    /// The SSH capability adapter.
    pub computer: Arc<dyn BotComputerPort>,
    /// The delivery, metrics, and membership host.
    pub host: Arc<dyn BotHost>,
    /// The quota and Hosted Compute port.
    pub quota: Arc<dyn BotQuotaPort>,
    /// The feature flag port for Run-scoped flag snapshots.
    pub flags: Arc<dyn BotFlagsPort>,
    /// The Run execution entry points.
    pub executor: Arc<dyn BotRunExecutor>,
}

impl PlaneHolder {
    /// Returns the Space's wall and monotonic clock.
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn neha::clock::Clock> {
        self.expiry.clock_ref()
    }

    /// Returns whether the owning Space has begun closing.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Returns the managed process sessions this process knows about.
    pub fn process_sessions(&self) -> Arc<ProcessSessions> {
        Arc::clone(
            &self
                .runtime
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .process_sessions,
        )
    }
}
