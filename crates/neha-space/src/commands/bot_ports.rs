//! App-side adapters implementing the Bot runtime's ports.
//!
//! Every concrete Space handle — the `CommandPlane`, the Model client, the
//! Computer link table, the SSH pool, the quota seams, and the Run executor —
//! stays in this layer. The Bot domain only sees the narrow traits in
//! [`neha_bot::ports`].

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::billing::UsageMeter;
use neha::id::Id;
use neha::record::{Event, SshComputerConfig};
use neha::surface::ProviderProtocol;
use neha::time::Timestamp;
use neha::usage::ProviderScope;
use serde_json::Value;

use crate::commands::plane::CommandPlane;
use crate::config::ApprovalsConfig;
use crate::error::ApiError;
use crate::model::web_search::{
    ClientSearchPurpose, ClientSearchScope, ResolvedClientSearch, WebToolPlan,
    can_user_configure_search, effective_web_search, plan_step_web_tools, resolve_client_search,
};
use crate::secrets::Secrets;
use neha_bot::error::BotError;
use neha_bot::ports::{
    BotBlobPort, BotComputerAccess, BotComputerPort, BotDeliveryDecision, BotFlagsPort, BotHost,
    BotLinksPort, BotModelPort, BotProcessManager, BotProcessManagerFactory, BotQuotaPort,
    BotRunExecutor, BotSecrets, BotToolFailureStatus, PlaneHolder, PrivateModelCall,
    ResolvedRunModel, RunOriginCheck, RunOriginMessage, RunWebSearchPlan,
};
use neha_bot::run::RunDeps;
use neha_bot::run::auto_review::{
    MAX_REVIEW_OUTPUT, MAX_REVIEW_OUTPUT_THINKING, ResolvedReviewModel, ReviewFailureKind,
    ReviewModelSource, ReviewResolution, ReviewTarget,
};
use neha_bot::run::ssh_plan::{SshCreatePlan, SshCreateTarget};
use neha_model_client::{ChatMessage, ChatRequest, ChatRole, ModelClient, ModelError, SpaceModel};
use neha_record::state::{
    AutomationView, BotView, ModelView, ProviderView, SharedState, State, StateAccess as _,
    StateRef,
};
use neha_record_sql::store::{ProjectedStore, RecordBackend};

/// Maps one command-surface failure to the Bot domain's error.
pub(crate) fn bot_error(error: ApiError) -> BotError {
    match error.code() {
        neha::error::ErrorCode::Internal => BotError::Internal,
        neha::error::ErrorCode::InvalidArgument => {
            BotError::InvalidArgument(error.message().to_owned())
        }
        neha::error::ErrorCode::NotFound => BotError::NotFound(error.message().to_owned()),
        neha::error::ErrorCode::Forbidden | neha::error::ErrorCode::McpDomainNotAllowed => {
            BotError::Forbidden(error.message().to_owned())
        }
        neha::error::ErrorCode::Conflict => BotError::Conflict(error.message().to_owned()),
        neha::error::ErrorCode::Unavailable => BotError::Unavailable(error.message().to_owned()),
        neha::error::ErrorCode::IdempotencyConflict => {
            BotError::IdempotencyConflict(error.message().to_owned())
        }
        neha::error::ErrorCode::UnsupportedVersion => {
            BotError::UnsupportedVersion(error.message().to_owned())
        }
        _ => BotError::Internal,
    }
}

/// Maps one Model client failure to the scrubbed Auto review diagnostic kind.
fn classify_review_model_error(error: &ModelError) -> ReviewFailureKind {
    if matches!(error, ModelError::Truncated { .. }) {
        ReviewFailureKind::Truncated
    } else if matches!(error, ModelError::ContextTooLarge) {
        ReviewFailureKind::ContextError
    } else if error.transport_kind() == Some("timeout") {
        ReviewFailureKind::Timeout
    } else {
        ReviewFailureKind::ProviderError
    }
}

/// Builds the Bot-facing plane holder from a command plane.
pub(crate) fn plane_holder(plane: &Arc<CommandPlane>) -> Arc<PlaneHolder> {
    Arc::new(PlaneHolder {
        store: Arc::clone(&plane.store),
        state: plane.state.clone(),
        events: plane.events.clone(),
        runs: Arc::clone(&plane.runs),
        locks: Arc::clone(&plane.locks),
        blobs: Arc::clone(plane) as Arc<dyn BotBlobPort>,
        secrets: Arc::clone(&plane.secrets) as Arc<dyn BotSecrets>,
        expiry: plane.expiry.clone(),
        automation: Arc::clone(&plane.automation),
        closed: Arc::clone(&plane.closed),
        runtime: plane.bot_runtime.clone(),
        review_timeout: plane.config.approvals.review_timeout,
        in_process_hosted: plane.local_hosted.is_some() && plane.worker_runtime.is_none(),
        links: Arc::clone(plane) as Arc<dyn BotLinksPort>,
        computer: Arc::clone(plane) as Arc<dyn BotComputerPort>,
        host: Arc::clone(plane) as Arc<dyn BotHost>,
        quota: Arc::clone(plane) as Arc<dyn BotQuotaPort>,
        flags: Arc::clone(plane) as Arc<dyn BotFlagsPort>,
        executor: Arc::clone(plane) as Arc<dyn BotRunExecutor>,
    })
}

impl BotFlagsPort for CommandPlane {
    fn snapshot_run_flags(&self, acting: Id) -> neha::flags::RunFlags {
        let ruleset = self.effective_flags();
        let state = self.state.read().ok();
        crate::commands::feature_flags::snapshot_run_flags(&ruleset, state.as_deref(), acting)
    }
}

impl BotBlobPort for CommandPlane {
    fn get<'a>(&'a self, digest: &'a str) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            self.blobs
                .get(digest)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn put_slice<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.blobs
                .put_slice(bytes)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn vision_picture<'a>(
        &'a self,
        sha256: &'a str,
    ) -> BoxFuture<'a, Option<neha::computer::Picture>> {
        Box::pin(async move { crate::vision::vision_picture(&self.blobs, sha256).await })
    }
}

impl BotSecrets for Secrets {
    fn put_named_secret<'a>(
        &'a self,
        name: &'a str,
        value: &'a [u8],
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            Secrets::put_named_secret(self, name, value)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn get_named_secret<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            Secrets::get_named_secret(self, name)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn delete_named_secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            Secrets::delete_named_secret(self, name)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

/// The in-process process manager adapter for one local Computer.
pub(crate) struct SpaceProcessManager {
    inner: Arc<neha_computer::ProcessManager>,
}

impl BotProcessManager for SpaceProcessManager {
    fn attach_events(&self) -> tokio::sync::mpsc::UnboundedReceiver<neha::computer::SessionEvent> {
        self.inner.attach_events()
    }

    fn reclaim_expired_background(&self) -> usize {
        self.inner.reclaim_expired_background()
    }

    fn stop_scope(&self, bot: &str, owner_key: Option<&str>, session: Option<&str>) {
        self.inner.stop_scope(bot, owner_key, session);
    }

    fn conversation<'a>(
        &'a self,
        bot: &'a str,
        owner_key: &'a str,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<neha::coding_conversation::CodingConversationTurn>, String>>
    {
        Box::pin(async move {
            self.inner
                .conversation(
                    neha_computer::SessionOwner::Background { bot, owner_key },
                    session,
                )
                .await
        })
    }
}

/// The Space's concrete in-process process managers, keyed by Computer.
///
/// Installed as [`ProcessSessions`](neha_bot::process_sessions::ProcessSessions)'s
/// factory and held on [`CommandPlane`] so app-side callers recover the
/// concrete [`neha_computer::ProcessManager`] directly by Computer id without
/// `dyn Any` downcasting.
#[derive(Default)]
pub(crate) struct SpaceProcessManagers {
    managers: Mutex<HashMap<Id, Arc<neha_computer::ProcessManager>>>,
}

impl SpaceProcessManagers {
    /// Returns the concrete process manager for one Computer, if one was created.
    pub(crate) fn get(&self, computer: Id) -> Option<Arc<neha_computer::ProcessManager>> {
        self.managers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&computer)
            .cloned()
    }
}

impl BotProcessManagerFactory for SpaceProcessManagers {
    fn new_manager(&self, computer: Id, scope: String) -> Arc<dyn BotProcessManager> {
        let inner = Arc::new(neha_computer::ProcessManager::with_scope(scope));
        self.managers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(computer, Arc::clone(&inner));
        Arc::new(SpaceProcessManager { inner })
    }
}

/// Builds a weak host handle for [`AutomationControl::install_host`] so
/// `CommandPlane -> AutomationControl -> BotHost` forms no `Arc` cycle.
pub(crate) fn weak_plane_host(plane: &Arc<CommandPlane>) -> Arc<dyn BotHost> {
    Arc::new(WeakPlaneHost(Arc::downgrade(plane)))
}

/// Builds one Run dependency bundle.
pub(crate) fn run_deps(
    plane: &Arc<CommandPlane>,
    model: Arc<ModelClient>,
    home_lock: Arc<dyn Any + Send + Sync>,
    tool_timeout: Duration,
) -> RunDeps {
    RunDeps {
        plane: plane_holder(plane),
        _home_lock: home_lock,
        model: Arc::new(PlaneModel {
            plane: Arc::clone(plane),
            client: model,
        }),
        tool_timeout,
    }
}

/// Weak host adapter used solely by `AutomationControl::install_host` to avoid
/// an `Arc` cycle between `CommandPlane` and `AutomationControl`.
struct WeakPlaneHost(Weak<CommandPlane>);

impl BotHost for WeakPlaneHost {
    fn publish(&self, events: &[Event]) {
        if let Some(plane) = self.0.upgrade() {
            BotHost::publish(plane.as_ref(), events);
        }
    }

    fn store_error(&self, operation: &str) {
        crate::metrics::install().store_error(operation);
    }

    fn tool_failure(&self, tool: &str, server: bool, status: BotToolFailureStatus) {
        record_tool_failure(tool, server, status);
    }

    fn resume_if_free<'a>(&'a self, run: Id) -> BoxFuture<'a, Vec<Id>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Vec::new();
            };
            BotHost::resume_if_free(plane.as_ref(), run).await
        })
    }

    fn delivery_decision<'a>(
        &'a self,
        bot: Id,
        child: &'a neha_record::state::RunView,
    ) -> BoxFuture<'a, Result<BotDeliveryDecision, BotError>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(BotDeliveryDecision::Ordinary {
                    excluded_runs: Vec::new(),
                });
            };
            BotHost::delivery_decision(plane.as_ref(), bot, child).await
        })
    }

    fn has_pending_claim_work<'a>(&'a self, run: Id) -> BoxFuture<'a, Result<bool, BotError>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(false);
            };
            BotHost::has_pending_claim_work(plane.as_ref(), run).await
        })
    }

    fn verify_run_origin_message<'a>(
        &'a self,
        check: RunOriginCheck,
    ) -> BoxFuture<'a, Result<RunOriginMessage, BotError>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(RunOriginMessage::Unverifiable);
            };
            BotHost::verify_run_origin_message(plane.as_ref(), check).await
        })
    }

    fn delegated_member_active<'a>(&'a self, account: Id) -> BoxFuture<'a, Result<bool, BotError>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(false);
            };
            BotHost::delegated_member_active(plane.as_ref(), account).await
        })
    }

    fn admit_write<'a>(
        &'a self,
        acting: Id,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), BotError>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Err(BotError::unavailable("the Space is closed"));
            };
            BotHost::admit_write(plane.as_ref(), acting, check_member).await
        })
    }

    fn schedule_container<'a>(&'a self, chat: Id) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(Vec::new());
            };
            BotHost::schedule_container(plane.as_ref(), chat).await
        })
    }

    fn schedule_for_bot<'a>(&'a self, bot: Id) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(Vec::new());
            };
            BotHost::schedule_for_bot(plane.as_ref(), bot).await
        })
    }

    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(plane) = self.0.upgrade() else {
                return Ok(());
            };
            BotHost::settle_thread_tasks(plane.as_ref(), chat, thread).await
        })
    }
    fn computer_resetting(&self, computer: Id) -> bool {
        let Some(plane) = self.0.upgrade() else {
            return true;
        };
        BotHost::computer_resetting(plane.as_ref(), computer)
    }
}

fn record_tool_failure(tool: &str, server: bool, status: BotToolFailureStatus) {
    let status = match status {
        BotToolFailureStatus::Failed => crate::metrics::ToolFailureStatus::Failed,
        BotToolFailureStatus::TimedOut => crate::metrics::ToolFailureStatus::TimedOut,
        BotToolFailureStatus::Unknown => crate::metrics::ToolFailureStatus::Unknown,
    };
    let builtin = neha_loop::tools::is_builtin(tool);
    crate::metrics::install().tool_failure(tool, builtin, server, status);
}

impl BotHost for CommandPlane {
    fn preflight_mcp_url_install<'a>(
        &'a self,
        acting: Id,
        bot: Id,
        url: &'a str,
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<(neha::record::PinnedMcpUrlApproval, String)>, BotError>> {
        Box::pin(async move {
            super::plugins::mcp_url::preflight(
                &self.dispatch_context(Id::new()).plugins_env(),
                acting,
                bot,
                url,
                name,
            )
            .await
            .map_err(bot_error)
        })
    }

    fn publish(&self, events: &[Event]) {
        crate::fanout::publish(&self.events, &self.state, &self.fanout, events);
    }

    fn store_error(&self, operation: &str) {
        crate::metrics::install().store_error(operation);
    }

    fn tool_failure(&self, tool: &str, server: bool, status: BotToolFailureStatus) {
        record_tool_failure(tool, server, status);
    }

    fn resume_if_free<'a>(&'a self, run: Id) -> BoxFuture<'a, Vec<Id>> {
        Box::pin(async move {
            crate::screens::resume_if_free(
                crate::screens::ControlResume {
                    state: &self.state,
                    screens: &self.screens,
                    store: &self.store,
                },
                run,
            )
            .await
            .into_iter()
            .flatten()
            .collect()
        })
    }

    fn delivery_decision<'a>(
        &'a self,
        bot: Id,
        child: &'a neha_record::state::RunView,
    ) -> BoxFuture<'a, Result<BotDeliveryDecision, BotError>> {
        Box::pin(async move {
            let decision = self
                .delivery_decision_locked(bot, child)
                .await
                .map_err(bot_error)?;
            Ok(match decision {
                crate::commands::DeliveryDecision::Ordinary { excluded_runs } => {
                    BotDeliveryDecision::Ordinary { excluded_runs }
                }
                crate::commands::DeliveryDecision::Continue { parent } => {
                    BotDeliveryDecision::Continue { parent }
                }
                crate::commands::DeliveryDecision::Wait => BotDeliveryDecision::Wait,
                crate::commands::DeliveryDecision::Settled { chat } => {
                    BotDeliveryDecision::Settled { chat }
                }
            })
        })
    }

    fn has_pending_claim_work<'a>(&'a self, run: Id) -> BoxFuture<'a, Result<bool, BotError>> {
        Box::pin(async move {
            crate::commands::board::has_pending_claim_work_locked(self, run)
                .await
                .map_err(bot_error)
        })
    }

    fn verify_run_origin_message<'a>(
        &'a self,
        check: RunOriginCheck,
    ) -> BoxFuture<'a, Result<RunOriginMessage, BotError>> {
        Box::pin(async move {
            crate::commands::board::verify_run_origin_message(self, check)
                .await
                .map_err(bot_error)
        })
    }

    fn delegated_member_active<'a>(&'a self, account: Id) -> BoxFuture<'a, Result<bool, BotError>> {
        Box::pin(async move {
            CommandPlane::delegated_member_active(self, account)
                .await
                .map_err(bot_error)
        })
    }

    fn admit_write<'a>(
        &'a self,
        acting: Id,
        check_member: bool,
    ) -> BoxFuture<'a, Result<(), BotError>> {
        Box::pin(async move {
            let context = self.dispatch_context(Id::new());
            crate::commands::admit_write_gate(&context, acting, check_member)
                .await
                .map_err(bot_error)
        })
    }

    fn schedule_container<'a>(&'a self, chat: Id) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            crate::commands::board::schedule_container(
                &self.store,
                &self.state,
                self.locks.groups(),
                &self.runs,
                chat,
                self.effective_max_concurrent_runs_per_bot(),
            )
            .await
            .map_err(|error| error.to_string())
        })
    }

    fn schedule_for_bot<'a>(&'a self, bot: Id) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            crate::commands::board::schedule_for_bot(
                &self.store,
                &self.state,
                self.locks.groups(),
                &self.runs,
                bot,
                self.effective_max_concurrent_runs_per_bot(),
            )
            .await
            .map_err(|error| error.to_string())
        })
    }

    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // `ProjectedStore::append` publishes committed events through
            // `ServerEventPublisher`; calling `BotHost::publish` again would
            // double-publish and trip `FanoutRouter`'s gap detector.
            let completed = crate::board::settle_thread_tasks(&self.store, chat, thread)
                .await
                .map_err(|error| error.to_string())?;
            if completed {
                // Schedule unlocked dependent Tasks asynchronously inside a
                // fresh `command_root` so callers holding `Rank::Groups`,
                // `Rank::Admit`, `Rank::ComputerAssignments`,
                // `Rank::Revocations`, or worker lifecycle locks never
                // self-deadlock or invert lock rank.
                let scope = self
                    .bot_runtime
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .process_sessions
                    .event_scope();
                let store = Arc::clone(&self.store);
                let state = self.state.clone();
                let locks = Arc::clone(&self.locks);
                let runs = Arc::clone(&self.runs);
                let closed = Arc::clone(&self.closed);
                let max_concurrent_runs = self.effective_max_concurrent_runs_per_bot();
                tokio::spawn(crate::commands::command_root(async move {
                    if closed.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    if let Some(deps) = scope.and_then(|scope| scope.upgrade()) {
                        if deps.plane.is_closed() {
                            return;
                        }
                        if let Ok(bots) = deps.plane.host.schedule_container(chat).await {
                            for bot in bots {
                                deps.plane.runs.enqueue_deps(&deps, bot);
                            }
                        }
                    } else {
                        let _ = crate::commands::board::schedule_container(
                            &store,
                            &state,
                            locks.groups(),
                            &runs,
                            chat,
                            max_concurrent_runs,
                        )
                        .await;
                    }
                }));
            }
            Ok(())
        })
    }
    fn computer_resetting(&self, computer: Id) -> bool {
        runtime_resetting(&self.runtime, computer)
    }
}

impl BotLinksPort for CommandPlane {
    fn online(&self, computer: Id) -> bool {
        self.links.online(computer)
    }

    fn online_changes(&self) -> Option<tokio::sync::broadcast::Receiver<Id>> {
        Some(self.links.channel_changes())
    }

    fn path_style(&self, computer: Id) -> neha::folder::PathStyle {
        self.links.path_style(computer)
    }

    fn declared_path_style(&self, computer: Id) -> Option<neha::folder::PathStyle> {
        self.links.declared_path_style(computer)
    }

    fn run_workspace(&self, run: Id, computer: Id) -> Option<String> {
        self.runtime
            .lock()
            .ok()
            .and_then(|runtime| runtime.run_workspace(run, computer))
    }

    fn reported_workspace(&self, computer: Id) -> Option<String> {
        self.links.reported_workspace(computer)
    }

    fn local_office_python(&self, computer: Id) -> Option<String> {
        self.links.local_office_python(computer)
    }

    fn hosted_workers(&self) -> bool {
        self.links.hosted_workers()
    }

    fn channel_version(&self, computer: Id) -> Option<u32> {
        self.links.channel_version(computer)
    }

    fn has_capability(&self, computer: Id, capability: &str) -> bool {
        self.links.has_capability(computer, capability)
    }

    fn supports_file_edit_window(&self, computer: Id) -> Option<bool> {
        self.links.supports_file_edit_window(computer)
    }

    fn computer_update_status(&self, computer: Id) -> Option<neha::computer::ComputerUpdateStatus> {
        self.links.update_info(computer).map(|info| info.status)
    }

    fn computer_update_capability(
        &self,
        computer: Id,
    ) -> Option<neha::computer::ComputerUpdateCapability> {
        self.links
            .update_info(computer)
            .and_then(|info| info.capability)
    }

    fn access_capabilities(&self, computer: Id) -> BotComputerAccess {
        bot_computer_access(&self.links, computer)
    }

    fn read_isolation(&self, computer: Id) -> Option<neha_computer::channel::ReadIsolationReport> {
        self.links.read_isolation(computer)
    }

    fn lock_revocations(&self) -> BoxFuture<'_, neha_record::locks::LockGuard<'_>> {
        Box::pin(async move { self.links.lock_revocations().await })
    }

    fn notify_background_changed(&self, computer: Id, acting: Option<Id>) {
        self.links.notify_background_changed(computer, acting);
    }

    fn stop_background_scope(
        &self,
        computer: Id,
        bot: &str,
        owner_key: Option<&str>,
        session: Option<&str>,
    ) {
        notify_stop_scope(&self.links, computer, bot, owner_key, session);
    }

    fn process_conversation<'a>(
        &'a self,
        computer: Id,
        bot: Id,
        owner_key: &'a str,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<neha::coding_conversation::CodingConversationTurn>, String>>
    {
        Box::pin(async move {
            let bot = bot.to_string();
            if let Some(manager) = self.local_process_managers.get(computer) {
                return manager
                    .conversation(
                        neha_computer::SessionOwner::Background {
                            bot: &bot,
                            owner_key,
                        },
                        session,
                    )
                    .await;
            }
            self.links
                .conversation(computer, &bot, owner_key, session)
                .await
        })
    }

    fn origin(&self, computer: Id) -> Option<String> {
        self.links.origin(computer)
    }

    fn public_host(&self) -> Option<String> {
        self.links.public_host()
    }

    fn worker_space_url(&self) -> Option<String> {
        self.links.worker_space_url()
    }

    fn offers_screen(&self, computer: Id, kind: &str) -> bool {
        self.links.offers_screen(computer, kind)
    }

    fn offers_apps(
        &self,
        state: &neha_record::state::State,
        computer: &neha_record::state::ComputerView,
        acting: Id,
    ) -> bool {
        let flag = neha::flags::FeatureFlag::LocalAppControl;
        self.links.offers_apps(computer, acting)
            && self
                .effective_flags()
                .is_enabled(flag, state.labs_override_for(acting, flag.as_key()))
    }

    fn has_app_driver(&self, computer: Id) -> bool {
        self.links.has_app_driver(computer, "local")
    }

    fn permission_granted(&self, computer: Id, kind: &str) -> Option<bool> {
        self.links.permission_granted(computer, kind)
    }

    fn platform_os(&self, computer: Id) -> Option<&'static str> {
        platform_os_wire(self.links.platform_os(computer))
    }

    fn resolve_app_target(
        &self,
        computer: Id,
        bot: Id,
        arguments: &serde_json::Value,
    ) -> Option<neha::computer::ResolvedAppTarget> {
        self.links.resolve_app_target(computer, bot, arguments)
    }

    fn supports_local_control(&self, computer: Id) -> bool {
        self.links.supports_local_control(computer)
    }

    fn computer_resetting(&self, computer: Id) -> bool {
        runtime_resetting(&self.runtime, computer)
    }

    fn supports_app_scroll_target(&self, computer: Id) -> bool {
        self.links.supports_app_scroll_target(computer)
    }

    fn mcp_servers(&self, computer: Id) -> Vec<neha::computer::McpServerInfo> {
        self.links.mcp_servers(computer)
    }

    fn offers_computer_mcp(&self, computer: &neha_record::state::ComputerView, acting: Id) -> bool {
        self.links.offers_computer_mcp(computer, acting)
    }

    fn mcp_list<'a>(
        &'a self,
        computer: Id,
        server: &'a str,
    ) -> BoxFuture<'a, Result<Vec<neha::computer::McpToolInfo>, String>> {
        mcp_list_links(&self.links, computer, server)
    }

    fn mcp_cached_tools(
        &self,
        computer: Id,
        server: &str,
    ) -> Option<Vec<neha::computer::McpToolInfo>> {
        self.links.mcp_cached_tools(computer, server)
    }

    fn mcp_discovery_in_cooldown(&self, computer: Id, server: &str) -> bool {
        self.links.mcp_discovery_in_cooldown(computer, server)
    }

    fn mcp_note_tools(&self, computer: Id, server: &str, tools: &[neha::computer::McpToolInfo]) {
        self.links.mcp_note_tools(computer, server, tools);
    }

    fn mcp_note_discovery_failure(&self, computer: Id, server: &str) {
        self.links.mcp_note_discovery_failure(computer, server);
    }

    fn mcp_discovery_budget(&self) -> Duration {
        self.links.mcp_discovery_budget()
    }

    fn mcp_warm_list(&self, computer: Id, server: &str) {
        self.links.mcp_warm_list(computer, server);
    }

    fn mcp_call<'a>(
        &'a self,
        computer: Id,
        bot: Id,
        server: &'a str,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> BoxFuture<'a, Result<neha::computer::McpToolResult, String>> {
        mcp_call_links(&self.links, computer, bot, server, tool, arguments)
    }
}

/// Reads the Space's reset gate, failing closed when the runtime lock is
/// poisoned: an unreadable runtime keeps Runs off the Computer.
fn runtime_resetting(runtime: &crate::state::SharedRuntime, computer: Id) -> bool {
    runtime
        .lock()
        .map_or(true, |runtime| runtime.is_resetting(computer))
}

/// Spells one Computer platform as the Bot port's wire name.
fn platform_os_wire(os: Option<neha_computer::channel::PlatformOs>) -> Option<&'static str> {
    use neha_computer::channel::PlatformOs;
    match os? {
        PlatformOs::Macos => Some("macos"),
        PlatformOs::Windows => Some("windows"),
        PlatformOs::Linux => Some("linux"),
    }
}

/// Returns one Computer's access capabilities in the Bot's own shape.
fn bot_computer_access(
    links: &crate::computer_link::ComputerLinks,
    computer: Id,
) -> BotComputerAccess {
    let access = links
        .access_capabilities(computer)
        .unwrap_or(crate::computer_link::AccessCapabilities::UNSUPPORTED);
    BotComputerAccess {
        grants: access.grants,
        full_access: access.full_access,
        supports_cwd: access.supports_cwd,
        path_style: access.path_style,
        sandboxed: access.sandboxed,
    }
}

/// Tells one Computer to end one owner's background sessions.
fn notify_stop_scope(
    links: &crate::computer_link::ComputerLinks,
    computer: Id,
    bot: &str,
    owner_key: Option<&str>,
    session: Option<&str>,
) {
    let Some(channel) = links.channel(computer) else {
        return;
    };
    channel.stop_process_scope(bot, owner_key, session);
}

impl BotLinksPort for crate::computer_link::ComputerLinks {
    fn online(&self, computer: Id) -> bool {
        ComputerLinks::online(self, computer)
    }

    fn online_changes(&self) -> Option<tokio::sync::broadcast::Receiver<Id>> {
        Some(ComputerLinks::channel_changes(self))
    }

    fn path_style(&self, computer: Id) -> neha::folder::PathStyle {
        ComputerLinks::path_style(self, computer)
    }

    fn declared_path_style(&self, computer: Id) -> Option<neha::folder::PathStyle> {
        ComputerLinks::declared_path_style(self, computer)
    }

    fn reported_workspace(&self, computer: Id) -> Option<String> {
        ComputerLinks::reported_workspace(self, computer)
    }

    fn local_office_python(&self, computer: Id) -> Option<String> {
        ComputerLinks::local_office_python(self, computer)
    }

    fn hosted_workers(&self) -> bool {
        ComputerLinks::hosted_workers(self)
    }

    fn channel_version(&self, computer: Id) -> Option<u32> {
        ComputerLinks::channel_version(self, computer)
    }

    fn has_capability(&self, computer: Id, capability: &str) -> bool {
        ComputerLinks::has_capability(self, computer, capability)
    }

    fn supports_file_edit_window(&self, computer: Id) -> Option<bool> {
        ComputerLinks::supports_file_edit_window(self, computer)
    }

    fn computer_update_status(&self, computer: Id) -> Option<neha::computer::ComputerUpdateStatus> {
        self.update_info(computer).map(|info| info.status)
    }

    fn computer_update_capability(
        &self,
        computer: Id,
    ) -> Option<neha::computer::ComputerUpdateCapability> {
        self.update_info(computer).and_then(|info| info.capability)
    }

    fn access_capabilities(&self, computer: Id) -> BotComputerAccess {
        bot_computer_access(self, computer)
    }

    fn read_isolation(&self, computer: Id) -> Option<neha_computer::channel::ReadIsolationReport> {
        ComputerLinks::read_isolation(self, computer)
    }

    fn lock_revocations(&self) -> BoxFuture<'_, neha_record::locks::LockGuard<'_>> {
        Box::pin(async move { ComputerLinks::lock_revocations(self).await })
    }

    fn notify_background_changed(&self, computer: Id, acting: Option<Id>) {
        ComputerLinks::notify_background_changed(self, computer, acting);
    }

    fn stop_background_scope(
        &self,
        computer: Id,
        bot: &str,
        owner_key: Option<&str>,
        session: Option<&str>,
    ) {
        notify_stop_scope(self, computer, bot, owner_key, session);
    }

    fn process_conversation<'a>(
        &'a self,
        computer: Id,
        bot: Id,
        owner_key: &'a str,
        session: &'a str,
    ) -> BoxFuture<'a, Result<Option<neha::coding_conversation::CodingConversationTurn>, String>>
    {
        Box::pin(async move {
            let bot = bot.to_string();
            self.conversation(computer, &bot, owner_key, session).await
        })
    }

    fn origin(&self, computer: Id) -> Option<String> {
        ComputerLinks::origin(self, computer)
    }

    fn supports_app_scroll_target(&self, computer: Id) -> bool {
        ComputerLinks::supports_app_scroll_target(self, computer)
    }

    fn public_host(&self) -> Option<String> {
        ComputerLinks::public_host(self)
    }

    fn worker_space_url(&self) -> Option<String> {
        ComputerLinks::worker_space_url(self)
    }

    fn offers_screen(&self, computer: Id, kind: &str) -> bool {
        ComputerLinks::offers_screen(self, computer, kind)
    }

    fn offers_apps(
        &self,
        _state: &neha_record::state::State,
        _computer: &neha_record::state::ComputerView,
        _acting: Id,
    ) -> bool {
        // Raw ComputerLinks has no feature-flag view; production Runs go
        // through `CommandPlane` so `FeatureFlag::LocalAppControl` is always
        // enforced. Fail closed here if ever called directly.
        false
    }

    fn has_app_driver(&self, computer: Id) -> bool {
        ComputerLinks::has_app_driver(self, computer, "local")
    }

    fn permission_granted(&self, computer: Id, kind: &str) -> Option<bool> {
        ComputerLinks::permission_granted(self, computer, kind)
    }

    fn platform_os(&self, computer: Id) -> Option<&'static str> {
        platform_os_wire(ComputerLinks::platform_os(self, computer))
    }

    fn resolve_app_target(
        &self,
        computer: Id,
        bot: Id,
        arguments: &serde_json::Value,
    ) -> Option<neha::computer::ResolvedAppTarget> {
        ComputerLinks::resolve_app_target(self, computer, bot, arguments)
    }

    fn supports_local_control(&self, computer: Id) -> bool {
        ComputerLinks::supports_local_control(self, computer)
    }

    fn computer_resetting(&self, _computer: Id) -> bool {
        // The reset mark lives on the Space's command plane, not in the link
        // table; this adapter is used for tool offering, never the Run queue.
        false
    }

    fn mcp_servers(&self, computer: Id) -> Vec<neha::computer::McpServerInfo> {
        ComputerLinks::mcp_servers(self, computer)
    }

    fn offers_computer_mcp(&self, computer: &neha_record::state::ComputerView, acting: Id) -> bool {
        ComputerLinks::offers_computer_mcp(self, computer, acting)
    }

    fn mcp_list<'a>(
        &'a self,
        computer: Id,
        server: &'a str,
    ) -> BoxFuture<'a, Result<Vec<neha::computer::McpToolInfo>, String>> {
        mcp_list_links(self, computer, server)
    }

    fn mcp_cached_tools(
        &self,
        computer: Id,
        server: &str,
    ) -> Option<Vec<neha::computer::McpToolInfo>> {
        ComputerLinks::mcp_cached_tools(self, computer, server)
    }

    fn mcp_discovery_in_cooldown(&self, computer: Id, server: &str) -> bool {
        ComputerLinks::mcp_discovery_in_cooldown(self, computer, server)
    }

    fn mcp_note_tools(&self, computer: Id, server: &str, tools: &[neha::computer::McpToolInfo]) {
        ComputerLinks::mcp_note_tools(self, computer, server, tools);
    }

    fn mcp_note_discovery_failure(&self, computer: Id, server: &str) {
        ComputerLinks::mcp_note_discovery_failure(self, computer, server);
    }

    fn mcp_discovery_budget(&self) -> Duration {
        ComputerLinks::mcp_discovery_budget(self)
    }

    fn mcp_warm_list(&self, computer: Id, server: &str) {
        ComputerLinks::mcp_warm_list(self, computer, server);
    }

    fn mcp_call<'a>(
        &'a self,
        computer: Id,
        bot: Id,
        server: &'a str,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> BoxFuture<'a, Result<neha::computer::McpToolResult, String>> {
        mcp_call_links(self, computer, bot, server, tool, arguments)
    }
}

use crate::computer_link::ComputerLinks;

/// Lists one Computer-local MCP server's tools over its live channel.
fn mcp_list_links<'a>(
    links: &'a ComputerLinks,
    computer: Id,
    server: &'a str,
) -> BoxFuture<'a, Result<Vec<neha::computer::McpToolInfo>, String>> {
    Box::pin(async move {
        // A cached tool list serves discovery without starting a cold server.
        if let Some(tools) = links.mcp_cached_tools(computer, server) {
            return Ok(tools);
        }
        let Some(link) = links.link(computer) else {
            return Err("the Computer went offline".to_owned());
        };
        link.mcp_list_shared(server).await
    })
}

/// Calls one tool of a Computer-local MCP server over its live channel.
fn mcp_call_links<'a>(
    links: &'a ComputerLinks,
    computer: Id,
    bot: Id,
    server: &'a str,
    tool: &'a str,
    arguments: &'a serde_json::Value,
) -> BoxFuture<'a, Result<neha::computer::McpToolResult, String>> {
    Box::pin(async move {
        let Some(link) = links.link(computer) else {
            return Err("the Computer went offline".to_owned());
        };
        // A server's call_timeout_secs may be raised up to the maximum; the
        // Space waits for that window plus the transport grace so the
        // Computer's own timeout answer reaches the Run instead of being cut
        // off early.
        let timeout =
            neha_computer::local::mcp::MAX_MCP_CALL_TIMEOUT + crate::remote::TIMEOUT_GRACE;
        let answer = tokio::time::timeout(
            timeout,
            link.mcp_call(links.next_id(), bot, server, tool, arguments.clone()),
        )
        .await;
        match answer {
            Ok(crate::computer_link::Answer::McpResult { content, is_error }) => {
                use base64::Engine as _;
                let content = content
                    .into_iter()
                    .map(|block| match block {
                        crate::computer_link::McpResultBlock::Text(text) => {
                            neha::computer::McpContentBlock::Text { text }
                        }
                        crate::computer_link::McpResultBlock::Picture(picture) => {
                            neha::computer::McpContentBlock::Image {
                                picture: neha::computer::WirePicture {
                                    media_type: picture.media_type,
                                    bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD
                                        .encode(&picture.bytes),
                                    width: picture.width,
                                    height: picture.height,
                                    display_width: picture.display_width,
                                    display_height: picture.display_height,
                                },
                            }
                        }
                    })
                    .collect();
                Ok(neha::computer::McpToolResult { content, is_error })
            }
            Ok(crate::computer_link::Answer::Failed(reason))
            | Ok(crate::computer_link::Answer::Gone(reason)) => Err(reason),
            Ok(_) => Err("the Computer answered a Computer MCP call unexpectedly".to_owned()),
            Err(_) => Err(
                "the Computer MCP server did not answer in time; the call was cancelled".to_owned(),
            ),
        }
    })
}

impl BotComputerPort for CommandPlane {
    fn ssh_settings_digest(&self, config: &SshComputerConfig, workspace: &str) -> String {
        neha_ssh::settings_digest(config, workspace)
    }

    fn ssh_read_only_refusal(&self, tool: &str) -> Option<&'static str> {
        neha_ssh::read_only_refusal(tool)
    }

    fn preflight_ssh_create<'a>(
        &'a self,
        target: &'a SshCreateTarget,
    ) -> BoxFuture<'a, Result<SshCreatePlan, BotError>> {
        Box::pin(async move {
            preflight_ssh_create(&self.ssh, &self.config.policy.security, target).await
        })
    }

    fn picture_from_jpeg(&self, bytes: Vec<u8>) -> Option<neha::computer::Picture> {
        neha_computer::picture::from_jpeg(bytes)
    }

    fn picture_from_jpeg_off_thread<'a>(
        &'a self,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Option<neha::computer::Picture>> {
        Box::pin(async move {
            // A full JPEG decode validates and sizes the image on CPU; keep it
            // off the Tokio worker that replays the Run.
            tokio::task::spawn_blocking(move || neha_computer::picture::from_jpeg(bytes))
                .await
                .ok()
                .flatten()
        })
    }

    fn hosted_computer_availability(
        &self,
        state: neha_record::state::StateRef<'_>,
        run: &neha_record::state::RunView,
    ) -> neha_bot::run::HostedComputerAvailability {
        super::runs::hosted_computer_availability_for_run(
            self.worker_runtime.as_deref(),
            state,
            run,
        )
    }

    fn latest_session_time_zone(&self, user: Id) -> Option<String> {
        self.presence.latest_time_zone(user)
    }
}

/// Returns the planned-settings digest for one resolved target and pinned key.
pub(crate) fn planned_digest(target: &SshCreateTarget, host_key_fingerprint: &str) -> String {
    neha_ssh::planned_settings_digest(&neha_ssh::PlannedSshSettings {
        entry: target.entry,
        sealed: target.sealed,
        host: &target.host,
        port: target.port,
        username: &target.username,
        host_key_fingerprint,
        workspace: &target.workspace,
        sharing: target.sharing,
        read_only: target.read_only,
    })
}

/// Probes an SSH host without a credential and pins the host key it presents.
///
/// The deployment's SSH egress policy and outbound address resolution run
/// before the probe so an unreachable or forbidden address refuses the card
/// with the same sentence the create command answers. No secret is read.
pub(crate) async fn preflight_ssh_create(
    ssh: &neha_ssh::SshPool,
    security: &crate::net::SecurityPolicy,
    target: &SshCreateTarget,
) -> Result<SshCreatePlan, BotError> {
    if let Some(refusal) = ssh.dial_refusal() {
        return Err(BotError::invalid_argument(refusal));
    }
    crate::net::resolve_outbound_tcp(
        &target.host,
        target.port,
        security.allow_private_endpoints,
        &security.outbound_allowlist,
    )
    .await
    .map_err(|error| BotError::invalid_argument(error.to_string()))?;
    let probe = ssh
        .probe(
            None,
            None,
            neha_ssh::SshProbeInput {
                host: &target.host,
                port: target.port,
                username: &target.username,
                auth: None,
                host_key_fingerprint: None,
            },
        )
        .await
        .map_err(BotError::invalid_argument)?;
    if !probe.reachable {
        let reason = probe
            .error
            .unwrap_or_else(|| format!("cannot reach {}:{}", target.host, target.port));
        return Err(BotError::invalid_argument(reason));
    }
    if let Some(error) = probe.error {
        return Err(BotError::invalid_argument(error));
    }
    let Some(host_key_fingerprint) = probe.host_key_fingerprint else {
        return Err(BotError::invalid_argument(format!(
            "{}:{} presented no host key fingerprint",
            target.host, target.port
        )));
    };
    neha_ssh::validate_settings(
        &target.host,
        target.port,
        &target.username,
        &host_key_fingerprint,
    )
    .map_err(BotError::invalid_argument)?;
    let settings_digest = planned_digest(target, &host_key_fingerprint);
    Ok(SshCreatePlan {
        target: target.clone(),
        host_key_fingerprint,
        settings_digest,
    })
}

/// The quota seams one adapter reads.
struct QuotaSeams<'a> {
    store: &'a ProjectedStore,
    identity: &'a crate::identity::Identity,
    delegated_models: Option<(Id, &'a Arc<dyn crate::seam::DelegatedModels>)>,
    reservations: &'a Arc<neha_record::billing::QuotaReservations>,
    unsynced_deployment: &'a neha_record::billing::UnsyncedDeploymentFlag,
    worker_runtime: Option<&'a crate::workers::WorkerRuntime>,
    compute_meter: Option<&'a Arc<crate::compute_meter::ComputeMeter>>,
}

impl QuotaSeams<'_> {
    fn draining_reason(&self, computer: Id) -> Option<String> {
        self.worker_runtime?.draining_reason(computer)
    }

    async fn hosted_compute_billed(&self) -> bool {
        let Some(meter) = self.compute_meter else {
            return false;
        };
        meter.policy().await.rate_micro_usd_per_hour != 0
    }

    #[allow(clippy::too_many_arguments)]
    async fn check_run_quota(
        &self,
        store: &dyn RecordBackend,
        scope: ProviderScope,
        model_name: &str,
        model_priced: bool,
        model_free: bool,
        acting: Id,
        now: Timestamp,
        in_group: bool,
    ) -> Result<(), BotError> {
        let (space_id, delegated) = match self.delegated_models {
            Some((space_id, delegated)) => (Some(space_id), Some(delegated)),
            None => (None, None),
        };
        let worker_runtime = self
            .worker_runtime
            .map(|worker| worker as &dyn neha_record::billing::BillingNotifier);
        if let Err(refusal) = neha_record::billing::check_quota_allowed_for_model(
            neha_record::billing::QuotaCheckContext {
                store,
                delegated_models: delegated,
                space_id,
                subject_resolver: Some(self.identity),
                reservations: Some(self.reservations),
                unsynced_deployment: Some(self.unsynced_deployment),
                worker_runtime,
                scope,
                model_name,
                model_priced,
                acting_user: acting,
                skip_when_low_budget: false,
                now,
            },
            model_free,
        )
        .await
        {
            return Err(BotError::invalid_argument(
                neha_bot::run::quota_refusal_text(refusal, in_group),
            ));
        }
        Ok(())
    }

    async fn automation_quota_refusal(
        &self,
        state: StateRef<'_>,
        work: &AutomationView,
        in_group: bool,
        now: Timestamp,
    ) -> Option<String> {
        let (bot_model_id, local_model) = {
            let state = state.read().ok()?;
            let bot_model_id = state.bots.get(&work.bot).and_then(|bot| bot.model);
            let local_model = bot_model_id.and_then(|model_id| {
                let model = state.models.get(&model_id)?;
                let provider = state.providers.get(&model.provider)?;
                Some((
                    provider.scope,
                    model.name.clone(),
                    model.pricing.is_some(),
                    model
                        .pricing
                        .as_ref()
                        .is_some_and(neha::usage::ModelPricing::is_free),
                ))
            });
            (bot_model_id, local_model)
        };
        let deployment = if local_model.is_some() {
            None
        } else {
            match crate::model::deployment::try_load_deployment_catalog(
                self.delegated_models,
                Some((self.identity, work.creator)),
            )
            .await
            {
                Ok(catalog) => catalog,
                Err(_) => {
                    return Some(neha_bot::run::quota_refusal_text(
                        neha::billing::QuotaRefusal::StoreUnavailable,
                        in_group,
                    ));
                }
            }
        };
        let target: Option<(ProviderScope, String, bool, bool)> = if let Some(local) = local_model {
            Some(local)
        } else if let Some(selected_id) = bot_model_id {
            deployment.as_ref().and_then(|catalog| {
                catalog
                    .models
                    .iter()
                    .find(|model| model.id == selected_id)
                    .map(|model| {
                        (
                            ProviderScope::Deployment,
                            model.name.clone(),
                            model.pricing.is_some(),
                            model
                                .pricing
                                .as_ref()
                                .is_some_and(neha::usage::ModelPricing::is_free),
                        )
                    })
            })
        } else {
            let policy = self.store.usage().quota_policy().await.unwrap_or_default();
            let (effective_default, local_default, has_space_default) = {
                let state = state.read().ok()?;
                let effective = crate::commands::effective_space_default_model_id(
                    &state,
                    &policy,
                    deployment.as_ref(),
                );
                let local = effective.and_then(|id| {
                    let model = state.models.get(&id)?;
                    let provider = state.providers.get(&model.provider)?;
                    Some((
                        provider.scope,
                        model.name.clone(),
                        model.pricing.is_some(),
                        model
                            .pricing
                            .as_ref()
                            .is_some_and(neha::usage::ModelPricing::is_free),
                    ))
                });
                (effective, local, state.default_model().is_some())
            };
            if let Some(local) = local_default {
                Some(local)
            } else if let Some(default_id) = effective_default
                && let Some(model) = deployment
                    .as_ref()
                    .and_then(|catalog| catalog.models.iter().find(|m| m.id == default_id))
            {
                Some((
                    ProviderScope::Deployment,
                    model.name.clone(),
                    model.pricing.is_some(),
                    model
                        .pricing
                        .as_ref()
                        .is_some_and(neha::usage::ModelPricing::is_free),
                ))
            } else if effective_default.is_none()
                && !has_space_default
                && let Some(catalog) = deployment.as_ref()
                && catalog.default_model_id.is_some()
                && (catalog.ever_funded || catalog.default_is_free())
            {
                let model = catalog
                    .default_model_id
                    .and_then(|id| catalog.models.iter().find(|m| m.id == id));
                Some((
                    ProviderScope::Deployment,
                    model.map_or_else(String::new, |m| m.name.clone()),
                    model.is_none_or(|m| m.pricing.is_some()),
                    model.is_some_and(|m| {
                        m.pricing
                            .as_ref()
                            .is_some_and(neha::usage::ModelPricing::is_free)
                    }),
                ))
            } else {
                None
            }
        };
        let (scope, model_name, model_priced, model_free) = target?;
        let (space_id, delegated) = match self.delegated_models {
            Some((space_id, delegated)) => (Some(space_id), Some(delegated)),
            None => (None, None),
        };
        let record = self.store.record();
        let meter_worker = self.compute_meter.and_then(|meter| meter.worker_runtime());
        let worker_runtime = self
            .worker_runtime
            .or(meter_worker.as_deref())
            .map(|worker| worker as &dyn neha_record::billing::BillingNotifier);
        if let Err(refusal) = neha_record::billing::check_quota_allowed_for_model(
            neha_record::billing::QuotaCheckContext {
                store: record.as_ref(),
                delegated_models: delegated,
                space_id,
                subject_resolver: Some(self.identity),
                reservations: Some(self.reservations),
                unsynced_deployment: Some(self.unsynced_deployment),
                worker_runtime,
                scope,
                model_name: &model_name,
                model_priced,
                acting_user: work.creator,
                skip_when_low_budget: false,
                now,
            },
            model_free,
        )
        .await
        {
            return Some(neha_bot::run::quota_refusal_text(refusal, in_group));
        }
        None
    }
}

impl CommandPlane {
    fn quota_seams(&self) -> QuotaSeams<'_> {
        QuotaSeams {
            store: &self.store,
            identity: &self.identity,
            delegated_models: self.delegated_models(),
            reservations: &self.quota_reservations,
            unsynced_deployment: &self.unsynced_deployment,
            worker_runtime: self.worker_runtime.as_deref(),
            compute_meter: self.compute_meter.as_ref(),
        }
    }
}

impl crate::commands::CommandContext<'_> {
    fn quota_seams(&self) -> QuotaSeams<'_> {
        QuotaSeams {
            store: self.store(),
            identity: self.identity(),
            delegated_models: self.delegated_models(),
            reservations: self.quota_reservations(),
            unsynced_deployment: self.unsynced_deployment(),
            worker_runtime: self.worker(),
            compute_meter: self.compute_meter(),
        }
    }
}

/// A bare Model client wrapped so it fits the port for tests that exercise
/// private Model calls without a command plane.
#[cfg(test)]
pub(crate) struct BareModelClient(pub(crate) ModelClient);

#[cfg(test)]
impl BotModelPort for BareModelClient {
    fn complete<'a>(
        &'a self,
        call: &'a PrivateModelCall<'a>,
        request: neha_loop::ModelRequest,
    ) -> BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>> {
        Box::pin(async move {
            let mut model = SpaceModel::new(
                &self.0,
                call.base_url,
                call.api_key,
                call.model,
                call.provider,
                call.protocol,
                call.thinking.clone(),
            )
            .with_provider_scope(call.provider_scope)
            .with_reads_images(call.reads_images)
            .with_vendor(call.vendor)
            .with_cache_key(call.cache_key.clone())
            .with_rate_limit_sink(call.on_rate_limit.clone())
            .with_first_stream_delta_sink(call.on_first_stream_delta.clone());
            if let Some(guard) = call.budget {
                model = model.with_budget_guard(guard);
            }
            if let Some(abort) = call.abort {
                model = model.with_abort_guard(abort);
            }
            if let Some(watch) = &call.abort_watch {
                model = model.with_abort_watch(watch.clone());
            }
            if let Some(meter) = &call.meter {
                model = model.with_usage_meter(Arc::clone(meter));
            }
            if let Some(flag) = &call.visible_text_seen {
                let (delta_flag, restart_flag) = (Arc::clone(flag), Arc::clone(flag));
                model = model
                    .with_text_delta(Some(Arc::new(move |delta_text| {
                        if !delta_text.trim().is_empty() {
                            delta_flag.store(true, std::sync::atomic::Ordering::Release);
                        }
                    })))
                    .with_text_restart(Some(Arc::new(move || {
                        restart_flag.store(false, std::sync::atomic::Ordering::Release);
                    })));
            }
            let outcome = neha_loop::Model::complete(&model, request).await;
            if outcome.is_ok()
                && let Some(sink) = &call.on_first_stream_delta
            {
                sink();
            }
            outcome
        })
    }

    fn resolve_review<'a>(&'a self, _acting: Id) -> BoxFuture<'a, ReviewResolution> {
        unimplemented!("a bare Model client has no review resolution")
    }

    fn review_chat<'a>(
        &'a self,
        _target: &'a ReviewTarget,
        _run: Id,
        _system: &'a str,
        _user: &'a str,
        _max_output: u32,
        _draining: &'a (dyn Fn() -> Result<(), String> + Send + Sync),
        _meter: Option<&'a dyn UsageMeter>,
    ) -> BoxFuture<'a, Result<String, ReviewFailureKind>> {
        unimplemented!("a bare Model client has no review chat")
    }

    fn resolve_run_model<'a>(
        &'a self,
        _store: Option<&'a dyn RecordBackend>,
        _state: StateRef<'a>,
        _bot: &'a BotView,
        _chat: Id,
        _acting: Id,
        _default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> BoxFuture<'a, Result<ResolvedRunModel, BotError>> {
        unimplemented!("a bare Model client has no run Model resolution")
    }
}

impl BotQuotaPort for CommandPlane {
    fn draining_reason(&self, computer: Id) -> Option<String> {
        self.quota_seams().draining_reason(computer)
    }

    fn hosted_compute_billed(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.quota_seams().hosted_compute_billed().await })
    }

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
    ) -> BoxFuture<'a, Result<(), BotError>> {
        Box::pin(async move {
            self.quota_seams()
                .check_run_quota(
                    store,
                    scope,
                    model_name,
                    model_priced,
                    model_free,
                    acting,
                    now,
                    in_group,
                )
                .await
        })
    }

    fn automation_quota_refusal<'a>(
        &'a self,
        state: StateRef<'a>,
        work: &'a AutomationView,
        in_group: bool,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            self.quota_seams()
                .automation_quota_refusal(state, work, in_group, now)
                .await
        })
    }
}

impl BotQuotaPort for crate::commands::CommandContext<'_> {
    fn draining_reason(&self, computer: Id) -> Option<String> {
        self.quota_seams().draining_reason(computer)
    }

    fn hosted_compute_billed(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.quota_seams().hosted_compute_billed().await })
    }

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
    ) -> BoxFuture<'a, Result<(), BotError>> {
        Box::pin(async move {
            self.quota_seams()
                .check_run_quota(
                    store,
                    scope,
                    model_name,
                    model_priced,
                    model_free,
                    acting,
                    now,
                    in_group,
                )
                .await
        })
    }

    fn automation_quota_refusal<'a>(
        &'a self,
        state: StateRef<'a>,
        work: &'a AutomationView,
        in_group: bool,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            self.quota_seams()
                .automation_quota_refusal(state, work, in_group, now)
                .await
        })
    }
}

/// The Model adapter over a command plane and the Space's Model client.
struct PlaneModel {
    plane: Arc<CommandPlane>,
    client: Arc<ModelClient>,
}

/// The spoken-reply style a Run reads while a voice conversation listens.
///
/// It is appended to the Run's first System message only for a Run whose
/// Chat has an open voice session, so an ordinary chat Run keeps its prompt.
const VOICE_STYLE_INSTRUCTION: &str = "Voice conversation: answer in short, natural spoken sentences. \
Lead with the conclusion. Never read code blocks, file paths, URLs, or raw tables aloud; put details \
in the message.";

/// Appends the spoken-reply style to the Run's first System message, or
/// inserts a System message when the request carries none.
fn with_voice_style(mut request: neha_loop::ModelRequest) -> neha_loop::ModelRequest {
    let style = match request.messages.first_mut() {
        Some(message) if message.role == neha::model::Role::System => {
            let base = message.content.take().unwrap_or_default();
            message.content = Some(format!("{base}\n\n{VOICE_STYLE_INSTRUCTION}"));
            return request;
        }
        _ => VOICE_STYLE_INSTRUCTION,
    };
    request
        .messages
        .insert(0, neha::model::Message::system(style));
    request
}

/// The tool offer and the matching standalone supply, if one was selected.
pub(super) struct RunWebTools {
    pub plan: WebToolPlan,
    pub dedicated: Option<ResolvedClientSearch>,
    pub shared_audience: bool,
}

impl CommandPlane {
    async fn web_search_subject(
        &self,
        space_id: Id,
        acting: Id,
    ) -> Result<Option<String>, &'static str> {
        self.identity
            .delegated_subject(acting)
            .await
            .map_err(|error| {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.subject_lookup_failed",
                    %space_id,
                    user_id = %acting,
                    error = %error,
                    "cannot resolve delegated subject for web search"
                );
                "web_search failed: cannot verify Account identity right now; try again shortly"
            })
    }

    /// Resolves the web tools one Run step offers.
    ///
    /// Planning returns a hosted Deployment supply without opening its key;
    /// execution resolves the transient key. Both recheck settings, cooldowns,
    /// and paid-search admission against the Model bound to this Run, not the
    /// Bot's current default.
    pub(super) async fn resolve_run_web_tools(
        &self,
        state: StateRef<'_>,
        provider: &ProviderView,
        model: &ModelView,
        chat: Id,
        acting: Id,
        purpose: ClientSearchPurpose,
    ) -> Result<RunWebTools, &'static str> {
        use neha_model_client::web::{
            NativeSearchStrategy, SearchBackend, native_search_capability,
        };

        // A local setting takes precedence. Never skip an inherited Off, but
        // don't make a local search depend on the Account identity store.
        let delegated = self.delegated_models();
        let needs_deployment_config = if delegated.is_some() {
            let guard = state.read().map_err(|_| "the Space state is locked")?;
            let solo = guard.is_solo_owner_container(chat, acting);
            effective_web_search(&guard, acting, solo, None).1
                == crate::model::web_search::WebSearchScope::Default
        } else {
            false
        };
        let needs_deployment =
            needs_deployment_config || provider.scope == ProviderScope::Deployment;
        let upfront = delegated.filter(|_| needs_deployment);
        let (subject, deployment) = match upfront {
            Some((space_id, delegated)) => {
                let subject = self.web_search_subject(space_id, acting).await?;
                let deployment = if needs_deployment_config {
                    let deployment = delegated
                        .web_search_config()
                        .await
                        .map_err(|error| {
                            tracing::warn!(
                                target: "neha::billing",
                                event = "billing.web_search_config_lookup_failed",
                                %space_id,
                                user_id = %acting,
                                error = %error,
                                "cannot load delegated web search configuration"
                            );
                            "web_search failed: cannot verify Deployment web search settings right now; try again shortly"
                        })?;
                    Some(deployment)
                } else {
                    None
                };
                (subject, deployment)
            }
            None => (None, None),
        };
        let (solo, effective, scope, can_configure, search_scope) = {
            let guard = state.read().map_err(|_| "the Space state is locked")?;
            let solo = guard.is_solo_owner_container(chat, acting);
            let (effective, scope) =
                effective_web_search(&guard, acting, solo, deployment.as_ref());
            let can_configure = can_user_configure_search(&guard, acting, solo);
            let search_scope =
                ClientSearchScope::for_effective(&guard, acting, solo, scope, &effective);
            (solo, effective, scope, can_configure, search_scope)
        };
        let capability = match neha_bot::run::provider_protocol(provider) {
            Ok(protocol) => native_search_capability(
                protocol,
                provider.vendor.as_deref(),
                provider.metadata_vendor.as_deref(),
                &provider.base_url,
                &model.name,
            ),
            Err(_) => Default::default(),
        };
        let blocked = self.model.native_search_is_blocked(
            &provider.id.to_string(),
            &provider.base_url,
            &model.name,
        ) || (capability.strategy == NativeSearchStrategy::SeparateApi
            && self
                .model
                .is_search_cooling_down(SearchBackend::DeepSeekNativeAux, &provider.base_url));
        let decide = |source| {
            plan_step_web_tools(
                &effective,
                scope,
                capability,
                provider.scope,
                source,
                blocked,
                can_configure,
            )
        };
        // An auxiliary call already has its key and never needs to open a
        // second key slot or ask the Control Plane for paid search admission.
        let plan = decide(None);
        if effective.mode == neha::surface::WebSearchMode::Off || plan.client_search.is_some() {
            return Ok(RunWebTools {
                plan,
                dedicated: None,
                shared_audience: !solo,
            });
        }
        let resolve = |host, subject| {
            resolve_client_search(
                &self.model,
                &search_scope,
                &self.secrets,
                host,
                subject,
                acting,
                solo,
                scope,
                &effective,
                purpose,
            )
        };
        let mut resolved = resolve(upfront, subject).await;
        // A local setting with no usable key can still fall back to a matching
        // hosted backend. Verify the subject before opening that path.
        if resolved.is_none()
            && !needs_deployment
            && let Some((space_id, _)) = delegated
        {
            resolved = resolve(delegated, self.web_search_subject(space_id, acting).await?).await;
        }
        let plan = decide(resolved.as_ref().map(|search| search.source()));
        let dedicated = resolved.and_then(|search| search.into_resolved());
        Ok(RunWebTools {
            plan,
            dedicated,
            shared_audience: !solo,
        })
    }
}

impl PlaneModel {
    async fn plan_run_web_search(
        &self,
        state: StateRef<'_>,
        provider: &ProviderView,
        model: &ModelView,
        chat: Id,
        acting: Id,
    ) -> RunWebSearchPlan {
        let Ok(RunWebTools { plan, .. }) = self
            .plane
            .resolve_run_web_tools(
                state,
                provider,
                model,
                chat,
                acting,
                ClientSearchPurpose::Plan,
            )
            .await
        else {
            return RunWebSearchPlan::default();
        };
        RunWebSearchPlan {
            native_web_search: plan.native_web_search,
            offer_web_search: plan.offer_web_search,
            offer_web_fetch: plan.offer_web_fetch,
            unavailable: plan.unavailable,
        }
    }

    fn missing_bot_model_error(&self, bot: &BotView) -> BotError {
        let message = match bot.model_name.as_deref() {
            Some(name) => {
                format!("the Bot's Model \"{name}\" is no longer available; choose another Model")
            }
            None => "the Bot's Model is no longer available; choose another Model".to_owned(),
        };
        BotError::invalid_argument(message)
    }

    fn personal_refusal(&self, refusal: crate::model::personal::Refusal) -> BotError {
        use crate::model::personal::Refusal;
        match refusal {
            Refusal::Disabled => BotError::invalid_argument(
                "Personal Providers are disabled in this Space; switch this Bot to a Space or Deployment Model",
            ),
            Refusal::NotOwner => BotError::invalid_argument(
                "this Bot uses a Personal Model that is only usable by its owner",
            ),
            Refusal::NotPrivate => BotError::invalid_argument(
                "a Personal Model can only run in the owner's own Chat, solo Group, or solo Board; switch this Bot to a Space or Deployment Model",
            ),
        }
    }

    async fn resolve_run_model(
        &self,
        store: Option<&dyn neha_record_sql::store::RecordBackend>,
        state: StateRef<'_>,
        bot: &BotView,
        chat: Id,
        acting: Id,
        default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> Result<ResolvedRunModel, BotError> {
        let deployment = self.plane.delegated_models();
        let local_lookup = |selected: Id| -> Result<Option<(ModelView, ProviderView)>, BotError> {
            let state = state.read().map_err(|_| BotError::internal("state lock"))?;
            let Some(model) = state.models.get(&selected).cloned() else {
                return Ok(None);
            };
            let provider = state
                .providers
                .get(&model.provider)
                .cloned()
                .ok_or_else(|| {
                    BotError::invalid_argument(
                        "the Bot's Model has no Provider; choose another Model",
                    )
                })?;
            crate::model::personal::admit(&state, bot, chat, acting)
                .map_err(|refusal| self.personal_refusal(refusal))?;
            Ok(Some((model, provider)))
        };

        let (model, provider, api_key) = if let Some(selected) = bot.model {
            if let Some((model, provider)) = local_lookup(selected)? {
                let api_key = self
                    .plane
                    .secrets
                    .provider_key(provider.id)
                    .await
                    .map_err(|_| {
                        BotError::invalid_argument(
                            "the Provider key is missing; connect the Provider again",
                        )
                    })?;
                (model, provider, api_key)
            } else if let Some((space_id, delegated)) = deployment {
                let runtime = delegated
                    .resolve_runtime(space_id, selected)
                    .await
                    .map_err(|_| {
                        BotError::unavailable(
                            "the Deployment's hosted Model service is temporarily unavailable; try again later",
                        )
                    })?
                    .ok_or_else(|| self.missing_bot_model_error(bot))?;
                (runtime.model, runtime.provider, runtime.api_key)
            } else {
                return Err(self.missing_bot_model_error(bot));
            }
        } else {
            // Inherit the Space's effective default Model:
            // 1. Explicit Space Deployment default (if configured & still published)
            // 2. Space Provider default Model
            // 3. Operator's recommended Deployment default Model
            let policy = match store {
                Some(store) => store.quota_policy().await.unwrap_or_default(),
                None => neha_record::billing::StoredQuotaPolicy::default(),
            };
            let mut resolved_dep = None;
            if let Some(dep_default) = policy.default_deployment_model
                && let Some((space_id, delegated)) = deployment
                && let Ok(Some(runtime)) = delegated.resolve_runtime(space_id, dep_default).await
            {
                resolved_dep = Some((runtime.model, runtime.provider, runtime.api_key));
            }
            if let Some(dep) = resolved_dep {
                dep
            } else {
                let space_default = {
                    let state = state.read().map_err(|_| BotError::internal("state lock"))?;
                    state
                        .default_model()
                        .filter(|model| {
                            model
                                .overrides
                                .as_ref()
                                .and_then(|overrides| overrides.enabled)
                                != Some(false)
                                && state
                                    .providers
                                    .get(&model.provider)
                                    .is_none_or(|provider| provider.enabled != Some(false))
                        })
                        .cloned()
                        .map(|model| {
                            let provider = state.providers.get(&model.provider).cloned();
                            (model, provider)
                        })
                };
                if let Some((model, provider)) = space_default {
                    let provider = provider.ok_or_else(|| {
                        BotError::invalid_argument(
                            "the Space's default Model has no Provider; ask an Admin to connect a Provider",
                        )
                    })?;
                    let api_key =
                        self.plane
                            .secrets
                            .provider_key(provider.id)
                            .await
                            .map_err(|_| {
                                BotError::invalid_argument(
                                    "the Provider key is missing; connect the Provider again",
                                )
                            })?;
                    (model, provider, api_key)
                } else if let Some((space_id, delegated)) = deployment {
                    let subject = self
                        .plane
                        .identity
                        .delegated_subject(acting)
                        .await
                        .map_err(|error| {
                            tracing::warn!(
                                target: "neha::billing",
                                event = "billing.subject_lookup_failed",
                                %space_id,
                                user_id = %acting,
                                error = %error,
                                "failing closed because delegated subject could not be resolved for Deployment default Model"
                            );
                            BotError::unavailable(
                                "the Deployment's hosted Model service is temporarily unavailable; try again later",
                            )
                        })?;
                    let catalog = delegated.catalog(space_id, subject).await.ok();
                    let dep_id = catalog
                        .filter(|c| c.funded || c.ever_funded || c.default_is_free())
                        .and_then(|c| c.default_model_id);
                    let runtime = match dep_id {
                        Some(id) => delegated.resolve_runtime(space_id, id).await.ok().flatten(),
                        None => None,
                    }
                    .ok_or_else(|| {
                        BotError::invalid_argument(
                            "the Space has no default Model; ask an Admin to connect a Provider",
                        )
                    })?;
                    (runtime.model, runtime.provider, runtime.api_key)
                } else {
                    return Err(BotError::invalid_argument(
                        "the Space has no default Model; ask an Admin to connect a Provider",
                    ));
                }
            }
        };

        if provider.enabled == Some(false) {
            return Err(BotError::invalid_argument(
                "the Bot's Provider is disabled; enable it or choose another Model",
            ));
        }
        if model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            == Some(false)
        {
            return Err(BotError::invalid_argument(
                "the Bot's Model is disabled; choose another Model",
            ));
        }
        if !model.tools {
            return Err(BotError::invalid_argument(
                "the Bot's Model cannot call tools",
            ));
        }
        let thinking = match bot.thinking {
            Some(level) => {
                neha_bot::run::check_thinking_capability(&model, level)?;
                Some(level)
            }
            None if model.thinks => {
                neha_bot::run::selected_default_thinking(&model, default_thinking)
            }
            None => None,
        };
        let web_search = self
            .plan_run_web_search(state, &provider, &model, chat, acting)
            .await;
        Ok(ResolvedRunModel {
            model,
            provider,
            api_key,
            thinking,
            web_search,
        })
    }
}

impl BotModelPort for PlaneModel {
    fn complete<'a>(
        &'a self,
        call: &'a PrivateModelCall<'a>,
        request: neha_loop::ModelRequest,
    ) -> BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>> {
        Box::pin(async move {
            let mut model = SpaceModel::new(
                &self.client,
                call.base_url,
                call.api_key,
                call.model,
                call.provider,
                call.protocol,
                call.thinking.clone(),
            )
            .with_provider_scope(call.provider_scope)
            .with_reads_images(call.reads_images)
            .with_vendor(call.vendor)
            .with_cache_key(call.cache_key.clone())
            .with_rate_limit_sink(call.on_rate_limit.clone())
            .with_first_stream_delta_sink(call.on_first_stream_delta.clone());
            if let Some(guard) = call.budget {
                model = model.with_budget_guard(guard);
            }
            if let Some(abort) = call.abort {
                model = model.with_abort_guard(abort);
            }
            if let Some(watch) = &call.abort_watch {
                model = model.with_abort_watch(watch.clone());
            }
            if let Some(meter) = &call.meter {
                model = model.with_usage_meter(Arc::clone(meter));
            }
            // Only a Run step whose Chat has an open voice conversation
            // streams its text aloud; Pre-Text Steer preemption still observes
            // the first non-empty visible text increment without changing the
            // prompt style or wire behavior.
            let voice_sink = call.chat.and_then(|chat| self.plane.voice.sink(chat));
            let visible_text_seen = call.visible_text_seen.clone();
            let request = match (voice_sink, visible_text_seen) {
                (Some(sink), Some(flag)) => {
                    let (delta, restart) = (Arc::clone(&sink), Arc::clone(&sink));
                    let (delta_flag, restart_flag) = (Arc::clone(&flag), flag);
                    let run = call.run;
                    model = model
                        .with_text_delta(Some(Arc::new(move |delta_text| {
                            let seen = if !delta_text.trim().is_empty() {
                                delta_flag.store(true, std::sync::atomic::Ordering::Release);
                                true
                            } else {
                                delta_flag.load(std::sync::atomic::Ordering::Acquire)
                            };
                            if seen {
                                (delta.delta)(run, delta_text);
                            }
                        })))
                        .with_text_restart(Some(Arc::new(move || {
                            restart_flag.store(false, std::sync::atomic::Ordering::Release);
                            (restart.restart)(run);
                        })));
                    with_voice_style(request)
                }
                (Some(sink), None) => {
                    let (delta, restart) = (Arc::clone(&sink), Arc::clone(&sink));
                    let run = call.run;
                    model = model
                        .with_text_delta(Some(Arc::new(move |delta_text| {
                            (delta.delta)(run, delta_text);
                        })))
                        .with_text_restart(Some(Arc::new(move || (restart.restart)(run))));
                    with_voice_style(request)
                }
                (None, Some(flag)) => {
                    let (delta_flag, restart_flag) = (Arc::clone(&flag), flag);
                    model = model
                        .with_text_delta(Some(Arc::new(move |delta_text| {
                            if !delta_text.trim().is_empty() {
                                delta_flag.store(true, std::sync::atomic::Ordering::Release);
                            }
                        })))
                        .with_text_restart(Some(Arc::new(move || {
                            restart_flag.store(false, std::sync::atomic::Ordering::Release);
                        })));
                    request
                }
                (None, None) => request,
            };
            let outcome = neha_loop::Model::complete(&model, request).await;
            if outcome.is_ok()
                && let Some(sink) = &call.on_first_stream_delta
            {
                sink();
            }
            outcome
        })
    }

    fn restart_voice_stream(&self, chat: Id, run: Id) {
        if let Some(sink) = self.plane.voice.sink(chat) {
            (sink.restart)(run);
        }
    }

    fn resolve_review<'a>(&'a self, acting: Id) -> BoxFuture<'a, ReviewResolution> {
        Box::pin(async move {
            let plane = &self.plane;
            ReviewSource {
                state: &plane.state,
                approvals: &plane.config.approvals,
                secrets: &plane.secrets,
                store: plane.store.as_ref(),
                identity: &plane.identity,
                deployment: plane.delegated_models(),
                catalog: Some(plane.catalog.as_ref()),
            }
            .resolve(acting)
            .await
        })
    }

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
    ) -> BoxFuture<'a, Result<String, ReviewFailureKind>> {
        Box::pin(async move {
            let provider = target.provider.id.to_string();
            let thinking = &target.review_thinking;
            let max_output = max_output.max(if thinking.thinking_required {
                MAX_REVIEW_OUTPUT_THINKING
            } else {
                MAX_REVIEW_OUTPUT
            });
            let cache_key = format!("review:{}:{}", self.plane.space_id, run);
            let request = ChatRequest {
                base_url: &target.provider.base_url,
                api_key: &target.api_key,
                model: &target.model.name,
                provider: &provider,
                provider_scope: target.provider.scope,
                messages: vec![
                    ChatMessage::new(ChatRole::System, system),
                    ChatMessage::new(ChatRole::User, user),
                ],
                tools: Vec::new(),
                max_output: Some(max_output),
                protocol: target.protocol,
                static_system_bytes: None,
                thinking: None,
                thinking_map: None,
                explicit_reasoning_effort: thinking.effort.as_deref(),
                continuation: None,
                allow_empty: false,
                cache_key: Some(cache_key),
                disable_tools: false,
                vendor: target
                    .provider
                    .vendor
                    .as_deref()
                    .or(target.provider.metadata_vendor.as_deref()),
                native_web_search: None,
                on_text_delta: None,
                on_text_restart: None,
                on_rate_limit: None,
                on_first_stream_delta: None,
            };
            let started = std::time::Instant::now();
            match self
                .client
                .chat_with_controls(request, Some(draining), meter)
                .await
            {
                Ok(reply) => Ok(reply.text),
                Err(error) => {
                    let failure = classify_review_model_error(&error);
                    // A Pod handoff aborts the in-flight call cleanly; the
                    // approval path treats it as a drain, not a reviewer
                    // failure, so do not emit a failed-review warning.
                    if draining().is_err() {
                        return Err(failure);
                    }
                    let latency_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    tracing::warn!(
                        target: "neha::auto_review",
                        event = "auto_review.failed",
                        model = %target.model.name,
                        provider = %provider,
                        source = target.source.as_str(),
                        thinking_level = thinking.label,
                        latency_ms,
                        failure_kind = failure.as_str(),
                        "the Auto review Model call failed"
                    );
                    Err(failure)
                }
            }
        })
    }

    fn resolve_run_model<'a>(
        &'a self,
        store: Option<&'a dyn neha_record_sql::store::RecordBackend>,
        state: StateRef<'a>,
        bot: &'a BotView,
        chat: Id,
        acting: Id,
        default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> BoxFuture<'a, Result<ResolvedRunModel, BotError>> {
        Box::pin(self.resolve_run_model(store, state, bot, chat, acting, default_thinking))
    }

    fn refresh_run_web_search<'a>(
        &'a self,
        state: StateRef<'a>,
        provider: &'a ProviderView,
        model: &'a ModelView,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'a, Option<RunWebSearchPlan>> {
        Box::pin(async move {
            Some(
                self.plan_run_web_search(state, provider, model, chat, acting)
                    .await,
            )
        })
    }
}

impl BotRunExecutor for CommandPlane {
    fn finish_run<'a>(
        &'a self,
        deps: &'a RunDeps,
        pending: neha_bot::run::PendingRun,
    ) -> BoxFuture<'a, Result<neha_bot::run::Finished, BotError>> {
        Box::pin(async move {
            crate::commands::runs::finish_run(self, deps, pending)
                .await
                .map_err(bot_error)
        })
    }

    fn finish_quiet_run<'a>(
        &'a self,
        deps: &'a RunDeps,
        pending: neha_bot::run::PendingRun,
    ) -> BoxFuture<'a, Result<neha_bot::run::Finished, BotError>> {
        Box::pin(async move {
            crate::commands::runs::finish_quiet_run(self, deps, pending)
                .await
                .map_err(bot_error)
        })
    }

    fn resume_run<'a>(
        &'a self,
        deps: &'a RunDeps,
        run: &'a neha_record::state::RunView,
        recovered_at_control_request: bool,
    ) -> BoxFuture<'a, Result<neha_bot::run::Finished, BotError>> {
        Box::pin(async move {
            crate::commands::runs::resume_run(self, deps, run, recovered_at_control_request)
                .await
                .map_err(bot_error)
        })
    }
}

/// The handles Auto review resolution reads.
pub(crate) struct ReviewSource<'a> {
    pub(crate) state: &'a SharedState,
    pub(crate) approvals: &'a ApprovalsConfig,
    pub(crate) secrets: &'a Secrets,
    pub(crate) store: &'a ProjectedStore,
    pub(crate) identity: &'a crate::identity::Identity,
    pub(crate) deployment: Option<(Id, &'a Arc<dyn crate::seam::DelegatedModels>)>,
    pub(crate) catalog: Option<&'a crate::catalog::CatalogStore>,
}

/// One candidate resolved from Space state or the Deployment catalog.
struct Selection {
    model: ModelView,
    provider: ProviderView,
    protocol: ProviderProtocol,
    source: ReviewModelSource,
    deployment: bool,
}

/// The Space's explicit review Model choice as the current state sees it.
enum SpaceChoice {
    /// No explicit choice is recorded.
    Absent,
    /// The recorded id names a Space Model that is not usable.
    Unusable,
    /// The recorded id is not a Space Model; it may name a Deployment Model.
    Missing(Id),
    /// The recorded id names a usable Space Model.
    Local(Box<Selection>),
}

impl<'a> ReviewSource<'a> {
    /// Reads the Space's explicit choice from Hot state.
    fn space_choice(&self) -> (Option<Id>, SpaceChoice) {
        let Ok(state) = self.state.read() else {
            return (None, SpaceChoice::Absent);
        };
        let configured = state.review_model;
        let Some(id) = configured else {
            return (None, SpaceChoice::Absent);
        };
        let choice = match state.models.get(&id) {
            Some(model) => match state_selection(&state, model, ReviewModelSource::Space, None) {
                Some(selection) => SpaceChoice::Local(Box::new(selection)),
                None => SpaceChoice::Unusable,
            },
            None => SpaceChoice::Missing(id),
        };
        (configured, choice)
    }

    /// Reads the deployment-configured Model from Space state.
    fn config_choice(&self) -> (Option<Id>, Option<Selection>) {
        let Ok(state) = self.state.read() else {
            return (None, None);
        };
        let configured = state.review_model;
        let selection = self
            .approvals
            .review_model
            .as_deref()
            .and_then(|configured| config_selection(&state, configured));
        (configured, selection)
    }

    /// Resolves the effective default Model, then the acting User's Personal
    /// Model when no default is usable.
    fn default_or_personal_choice(
        &self,
        acting: Id,
        catalog: Option<&crate::seam::DeploymentModelCatalog>,
        policy: &neha_record::billing::StoredQuotaPolicy,
    ) -> (Option<Id>, Option<Selection>) {
        let Ok(state) = self.state.read() else {
            return (None, None);
        };
        let configured = state.review_model;
        // Try each default layer in priority order. A paused or no-tools
        // default is skipped so the next usable layer still reviews, instead
        // of jumping straight to the Personal fallback or no reviewer at all.
        let selection =
            crate::model::deployment::review_default_candidates(&state, policy, catalog)
                .into_iter()
                .find_map(|id| match state.models.get(&id) {
                    Some(model) => state_selection(&state, model, ReviewModelSource::Default, None),
                    None => catalog.and_then(|catalog| {
                        deployment_selection(catalog, id, ReviewModelSource::Default)
                    }),
                })
                .or_else(|| personal_selection(&state, acting));
        (configured, selection)
    }

    /// Resolves the Provider key or Deployment runtime for one selection.
    async fn target_for(&self, selection: &Selection) -> Option<ReviewTarget> {
        if selection.deployment {
            let (space_id, delegated) = self.deployment?;
            let runtime = delegated
                .resolve_runtime(space_id, selection.model.id)
                .await
                .ok()
                .flatten()?;
            if crate::model::personal::is_personal(&runtime.model, &runtime.provider)
                || !usable_model(&runtime.model, &runtime.provider)
            {
                return None;
            }
            let protocol = parse_protocol(&runtime.provider)?;
            let review_thinking = self
                .review_thinking_for(&runtime.model, &runtime.provider, protocol)
                .await;
            return Some(ReviewTarget {
                model: runtime.model,
                provider: runtime.provider,
                api_key: runtime.api_key,
                protocol,
                review_thinking,
                source: selection.source,
            });
        }
        let api_key = self
            .secrets
            .provider_key(selection.provider.id)
            .await
            .ok()?;
        let review_thinking = self
            .review_thinking_for(&selection.model, &selection.provider, selection.protocol)
            .await;
        Some(ReviewTarget {
            model: selection.model.clone(),
            provider: selection.provider.clone(),
            api_key,
            protocol: selection.protocol,
            review_thinking,
            source: selection.source,
        })
    }

    /// Resolves Auto review's cheapest reasoning control from the Model's
    /// mapping and what the catalog explicitly declares.
    async fn review_thinking_for(
        &self,
        model: &ModelView,
        provider: &ProviderView,
        protocol: ProviderProtocol,
    ) -> neha::surface::ReviewThinking {
        let support = match self.catalog {
            Some(catalog_store) => match catalog_store.catalog().await {
                Ok(catalog) => catalog
                    .lookup_model(
                        provider
                            .vendor
                            .as_deref()
                            .or(provider.metadata_vendor.as_deref()),
                        &model.name,
                        protocol,
                    )
                    .map_or(neha::surface::ReviewEffortSupport::Declared, |lookup| {
                        lookup.review_effort_support
                    }),
                Err(_) => neha::surface::ReviewEffortSupport::Declared,
            },
            None => neha::surface::ReviewEffortSupport::Declared,
        };
        neha::surface::review_thinking(protocol, model.thinking.as_ref(), support)
    }

    /// Finishes one selection with its resolved source and callable target.
    async fn finish(&self, configured: Option<Id>, selection: Selection) -> ReviewResolution {
        let target = self.target_for(&selection).await;
        let effective = match &target {
            Some(target) => ResolvedReviewModel {
                id: target.model.id,
                name: target.model.name.clone(),
                source: target.source,
            },
            None => ResolvedReviewModel {
                id: selection.model.id,
                name: selection.model.name.clone(),
                source: selection.source,
            },
        };
        ReviewResolution {
            configured,
            effective: Some(effective),
            target,
        }
    }

    /// Resolves Auto review's effective Model and callable target for `acting`.
    ///
    /// The order is the Space's explicit choice, the deployment's configured
    /// Model, the effective Space default, and finally the acting User's own
    /// Personal Model. A paused or disabled Provider or Model, a Model that
    /// cannot call tools, and another User's Personal Model are skipped at
    /// every step. A selected Model whose key or runtime is absent is still
    /// reported as effective, but `target` is `None`, so Auto keeps Standard.
    pub(crate) async fn resolve(&self, acting: Id) -> ReviewResolution {
        let (configured, space) = self.space_choice();
        let mut catalog = None;
        let mut catalog_loaded = false;
        match space {
            SpaceChoice::Local(selection) => return self.finish(configured, *selection).await,
            SpaceChoice::Missing(id) => {
                // A recorded id outside Space state may name a Deployment
                // Model. A failed catalog read must not silently fall down to
                // another reviewer, so it leaves the choice unresolved.
                match crate::model::deployment::try_load_deployment_catalog(
                    self.deployment,
                    Some((self.identity, acting)),
                )
                .await
                {
                    Ok(found) => {
                        catalog_loaded = true;
                        catalog = found;
                        if let Some(selection) = catalog.as_ref().and_then(|catalog| {
                            deployment_selection(catalog, id, ReviewModelSource::Space)
                        }) {
                            return self.finish(configured, selection).await;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.deployment_catalog_failed",
                            error = %error,
                            "cannot load the Deployment hosted Model catalog for the recorded review Model"
                        );
                        return ReviewResolution {
                            configured,
                            effective: None,
                            target: None,
                        };
                    }
                }
            }
            SpaceChoice::Absent | SpaceChoice::Unusable => {}
        }
        let (configured, config) = self.config_choice();
        if let Some(selection) = config {
            return self.finish(configured, selection).await;
        }
        if !catalog_loaded {
            match crate::model::deployment::try_load_deployment_catalog(
                self.deployment,
                Some((self.identity, acting)),
            )
            .await
            {
                Ok(found) => catalog = found,
                // A failed catalog read would hide the Deployment default and
                // could switch the reviewer to a Personal key; fail closed.
                Err(error) => {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.deployment_catalog_failed",
                        error = %error,
                        "cannot load the Deployment hosted Model catalog for Auto review"
                    );
                    return ReviewResolution {
                        configured,
                        effective: None,
                        target: None,
                    };
                }
            }
        }
        let policy = self.store.usage().quota_policy().await.unwrap_or_default();
        let (configured, selection) =
            self.default_or_personal_choice(acting, catalog.as_ref(), &policy);
        match selection {
            Some(selection) => self.finish(configured, selection).await,
            None => ReviewResolution {
                configured,
                effective: None,
                target: None,
            },
        }
    }
}

/// Parses the protocol one Provider speaks.
fn parse_protocol(provider: &ProviderView) -> Option<ProviderProtocol> {
    serde_json::from_value(Value::String(provider.protocol.clone())).ok()
}

/// Returns whether a Provider and Model can be called for review.
fn usable_model(model: &ModelView, provider: &ProviderView) -> bool {
    provider.enabled != Some(false)
        && model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            != Some(false)
        && model.tools
}

/// Resolves one Model held in Space state.
///
/// `personal_owner` is `Some` only for the acting User's own Personal Model;
/// every other priority rejects a Personal Model because its key belongs to
/// one User and a review runs for another.
fn state_selection(
    state: &State,
    model: &ModelView,
    source: ReviewModelSource,
    personal_owner: Option<Id>,
) -> Option<Selection> {
    let provider = state.providers.get(&model.provider)?;
    let personal = crate::model::personal::is_personal(model, provider);
    match personal_owner {
        Some(owner) => {
            if provider.owner != Some(owner) || !state.allow_personal_providers() {
                return None;
            }
        }
        None => {
            if personal {
                return None;
            }
        }
    }
    if !usable_model(model, provider) {
        return None;
    }
    let protocol = parse_protocol(provider)?;
    Some(Selection {
        model: model.clone(),
        provider: provider.clone(),
        protocol,
        source,
        deployment: false,
    })
}

/// Resolves one Deployment Model from the catalog.
fn deployment_selection(
    catalog: &crate::seam::DeploymentModelCatalog,
    id: Id,
    source: ReviewModelSource,
) -> Option<Selection> {
    let model = catalog.models.iter().find(|model| model.id == id)?;
    let provider = catalog
        .providers
        .iter()
        .find(|provider| provider.id == model.provider)?;
    if crate::model::personal::is_personal(model, provider) || !usable_model(model, provider) {
        return None;
    }
    let protocol = parse_protocol(provider)?;
    Some(Selection {
        model: model.clone(),
        provider: provider.clone(),
        protocol,
        source,
        deployment: true,
    })
}

/// Resolves the deployment-configured review Model by identifier or name.
fn config_selection(state: &State, configured: &str) -> Option<Selection> {
    if let Some(model) = configured
        .parse::<Id>()
        .ok()
        .and_then(|id| state.models.get(&id))
    {
        return state_selection(state, model, ReviewModelSource::Config, None);
    }
    let default = state.default_model().map(|model| model.id);
    let mut candidates: Vec<&ModelView> = state
        .models
        .values()
        .filter(|model| model.name == configured)
        .filter(|model| state_selection(state, model, ReviewModelSource::Config, None).is_some())
        .collect();
    candidates.sort_by_key(|model| model.id);
    let selected = candidates
        .iter()
        .find(|model| Some(model.id) == default)
        .copied()
        .or_else(|| candidates.first().copied())?;
    state_selection(state, selected, ReviewModelSource::Config, None)
}

/// Resolves the acting User's own usable Personal Model, if any.
fn personal_selection(state: &State, acting: Id) -> Option<Selection> {
    if !state.allow_personal_providers() {
        return None;
    }
    let mut candidates: Vec<&ModelView> = state
        .models
        .values()
        .filter(|model| {
            state
                .providers
                .get(&model.provider)
                .is_some_and(|provider| provider.owner == Some(acting))
        })
        .collect();
    candidates.sort_by_key(|model| model.id);
    candidates
        .into_iter()
        .find_map(|model| state_selection(state, model, ReviewModelSource::Personal, Some(acting)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;

    use super::runtime_resetting;

    #[test]
    fn a_poisoned_runtime_keeps_the_reset_gate_closed() {
        let runtime: crate::state::SharedRuntime = Default::default();
        let computer = Id::new();
        assert!(!runtime_resetting(&runtime, computer));
        runtime.lock().unwrap().begin_reset(computer);
        assert!(runtime_resetting(&runtime, computer));

        let runtime: crate::state::SharedRuntime = Default::default();
        let poison = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _guard = poison.lock().unwrap();
            panic!("poison the Space runtime");
        })
        .join();
        assert!(
            runtime_resetting(&runtime, Id::new()),
            "an unreadable runtime keeps Runs off the Computer"
        );
    }
}
