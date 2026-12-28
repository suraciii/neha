//! Command handlers.
//!
//! A handler validates the caller, writes the command's events, and returns
//! what the client should see. A Message that starts a run admits the run to
//! its Bot's queue and confirms the command with the run's place, while the
//! Space finishes the run in the background.
//!
//! A command that is already recorded never writes or creates anything
//! again: its recorded result is the answer.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::time::Duration;

#[cfg(test)]
use base64::Engine as _;
#[cfg(test)]
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD,
};
use neha::id::Id;
#[cfg(test)]
use neha::record::ApprovalScope;
use neha::record::{
    Author, CardData, Event, EventDraft, EventKind, MAX_PAGE_BYTES, PAGE_CARD_KIND,
    PAGE_MEDIA_TYPE, PageCardReference, PageCreated, PageSaved, check_page_title,
};
use neha::seq::Seq;
use neha::surface::{
    CommandCall, ComputerCreate, ComputerSshCreate, ComputerSshProbe, ComputerSshUpdate,
    ComputerUpdate,
};
use serde_json::{Value, json};

use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::SpaceConfig;
use crate::dispatch::send::message_send;
pub(crate) use crate::dispatch::send::{HandoffDeps, HandoffRequest, bot_handoff_message};
use crate::identity::{Account, Identity};
use crate::local::LocalSandboxRoot;
use neha_blob::blobs::Blobs;
use neha_bot::error::BotError;
pub(crate) use neha_bot::memory::{memory_entry_json, memory_limits_json};
#[cfg(feature = "test-support")]
pub(crate) use neha_bot::run::memory_pause;
#[cfg(test)]
use neha_bot::run::{MAX_TOOL_NAME_BYTES, mcp_call_identity_matches, plan_credential_request};
use neha_bot::runtime::SharedRuntime as BotRuntime;
use neha_record::conversation::drafts::MessageDraft;

use crate::error::ApiError;
use crate::identity::PairingAttempts;
use crate::secrets::Secrets;
use crate::state::SharedRuntime;
use crate::workers::WorkerRuntime;
use neha_record::state::{BotView, ComputerView, RuleView, State, StateAccess};
use neha_record_sql::store::{CommandRecord, ProjectedStore};

pub(crate) use crate::commit::append;
pub(crate) use crate::commit::{
    append_confirming, append_request, append_with_secrets, append_with_vault, store_error,
};
pub(crate) use board::{
    BoardCreateInput, BoardRun, BoardWrite, BotTaskOrigin, TaskCreateOptions, attach_from_bot,
    board_archive, board_canvas_save, board_create, board_delete, board_grant, board_grant_landing,
    board_update, create_from_bot, list_from_bot, plan_from_bot, schedule_container,
    schedule_for_bot, schedule_ready_containers, set_state_from_bot, settle_from_bot,
    task_create_from_bot,
};
pub(crate) use page::read_library_pages;

use neha_computer::LocalRuntime;

mod accounts;
mod admission;
pub(crate) mod approval_exceptions;
pub(crate) mod approvals;
pub(crate) mod attention;
pub(crate) mod authority;
mod billing;
mod board;
mod bot_capabilities;
pub(crate) mod bot_temp_chat_link;
mod bot_template;
pub(crate) mod bot_template_fetch;
mod bot_template_import;
mod bot_template_link;
pub(crate) mod bots;
pub(crate) use board::{DeliveryDecision, claim_cascade_drafts, resolve_claim};
pub(crate) mod bot_ports;
mod chats;
pub(crate) mod computers;
pub(crate) mod expiry_loop;
pub(crate) mod feature_flags;
mod file_quota;
pub(crate) mod landing;
pub(crate) mod management;
mod mcp;
mod mcp_app;
mod mcp_tools;
pub(crate) mod member_leave;
pub(crate) mod memory;
mod notifications;
mod oauth_client;
mod oauth_sign_in;
pub mod plane;
pub(crate) mod process_sessions_loop;
pub(crate) mod processes;
mod read_state;
pub mod responses;
pub(crate) mod retention_loop;
pub(crate) mod runs;
#[cfg(test)]
use crate::commands::runs::offered_tools;
pub(crate) use admission::admit_write_gate;
#[cfg(test)]
pub(crate) use computers::computer_delete_for_member_leave;
pub(crate) use mcp::selected_mcp_credential;
pub(crate) use neha_record::locks::GroupLocks;
pub(crate) use neha_record::locks::Locks;
pub use neha_record::locks::OwnedLockGuard;
#[doc(hidden)]
pub use neha_record::locks::command_root;
#[cfg(all(debug_assertions, any(test, feature = "test-support")))]
pub(crate) use neha_record::locks::in_lock_order_root;
pub use plane::CommandPlane;
pub(crate) use plugins::sync_builtin_plugins;
// The Bot command handlers use these Group and Computer helpers too; each
// name stays owned by its private module.
pub(crate) use chats::{
    group_archive, group_bot_subscribe, group_canvas_save, group_create, group_grant_revoke,
    group_grant_set, group_member_add, group_member_remove, group_update,
};
pub(crate) use computers::{
    computer_grant_add, computer_grant_remove, computer_reset, computer_users,
    discard_hosted_workspace, fresh_hosted, hosted_computer_available, hosted_workspace,
    local_computer, offer_computer, viewed_computer, viewed_computer_for,
};
// The tests drive the delegated check and the unkeyed fingerprint on their
// own, so the module keeps both reachable without exporting them to callers.
#[cfg(any(test, feature = "test-support"))]
pub(crate) use admission::fingerprint;
mod page;
mod plugins;
mod preferences;
mod provider_metadata;
mod providers;
pub(crate) mod questions;
pub(crate) use providers::{effective_space_default_model_id, load_deployment_catalog};
pub(crate) mod automation;
pub(crate) mod automation_loop;
mod control;
mod search;
mod skill;
pub(crate) mod skill_save;
pub(crate) mod space_info;
pub(crate) mod subagents;
pub(crate) mod suggestions;
mod vault;
mod web_search;
use crate::commands::approvals::{
    RuleInput, approval_cards_in, approval_decide, rule_add, rule_remove,
};
use crate::commands::automation::{
    create as automation_create, history as automation_history, list as automation_list,
    remove as automation_remove, run_now as automation_run, update as automation_update,
};
pub(crate) use crate::commands::bots::ensure_primary_bot;
use crate::commands::bots::{
    bot_create, bot_delete, bot_list, bot_move, bot_sharing, bot_show, bot_update,
};
use crate::commands::memory::{memory_list_with, memory_remove, memory_save};
use crate::commands::questions::question_decide;
#[cfg(any(test, feature = "test-support"))]
use crate::commands::runs::RunRuntime;
#[cfg(test)]
use crate::commands::runs::ScriptCall;
#[cfg(test)]
use crate::commands::runs::VaultSelection;
#[cfg(test)]
use crate::commands::runs::finish_completion;
pub(crate) use crate::commands::runs::hot_is_newer;
#[cfg(test)]
use crate::commands::runs::may_stop_run;
pub(crate) use crate::commands::runs::prepare_recovery;
#[cfg(test)]
use crate::commands::runs::prepare_recovery_replay;
#[cfg(test)]
use crate::commands::runs::prepare_resume_replay;
#[cfg(test)]
pub(crate) use crate::commands::runs::reasoning_row;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use crate::commands::runs::resume_run;
pub(crate) use crate::commands::runs::stop_end_events;
#[cfg(test)]
use crate::commands::runs::{
    MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES, browsers_offered_in, mcp_declaration_fits,
    screens_offered_in,
};
#[cfg(test)]
use crate::commands::runs::{
    MemoryWrite, ambiguous_path, ambiguous_path_at, grant_folder, lasting_rule_path, lasting_scope,
    path_matches, path_matches_at, path_parent, plan_memory, resolve_action_path, rule_matches,
    rule_matches_at, under_root,
};
#[cfg(test)]
use crate::commands::runs::{RedactingRuntime, VaultReasoningRedactor};
#[cfg(any(test, feature = "test-support"))]
use crate::commands::runs::{Scrubbed, redacted_result};
#[cfg(test)]
use crate::commands::runs::{UnreadableSecret, VaultValueRef, secret_environment};
#[cfg(test)]
use crate::commands::runs::{
    VaultRead, read_selected_vault_value, read_selected_vault_value_bounded, recorded_pictures,
};
#[cfg(test)]
use crate::commands::runs::{compaction_span, history_messages_for_run, model_message};
#[cfg(test)]
use crate::commands::runs::{content_carries_vault, scrubbed_app_card, serialized_redacted};
#[cfg(test)]
use crate::commands::runs::{distinct_forms, percent_encoded, redaction_spans};
use crate::commands::runs::{
    fill_run_summaries, run_item_detail, run_list, run_show, run_stop, run_trace,
};
#[cfg(test)]
use crate::commands::runs::{history_messages, system_prompt, system_prompt_with_memories};
#[cfg(test)]
use crate::commands::runs::{lasting_rule_path_at, path_covers, persistable_grant};
#[cfg(any(test, feature = "test-support"))]
use crate::commands::runs::{load_resume_continuation, verify_recovered_action};
#[cfg(test)]
use crate::commands::runs::{record_recovered_action, run_access, unrecoverable_action_reply};
#[cfg(test)]
use crate::plugins::PluginView;
use accounts::{
    space_quotas_update, space_settings, space_update, user_list, user_set_role, user_transfer,
};
use chats::{
    chat_list, chat_open, chat_read, conversation_list, conversation_read, file_list, group_delete,
    group_leave, group_list, group_show, group_threads_list,
};
pub(crate) use chats::{prepare_file, prepare_file_stream, record_prepared_file};
use computers::{
    DesktopUsage, computer_add, computer_admin_inventory, computer_admin_stop,
    computer_apply_update, computer_create, computer_delete, computer_execution_policy_set,
    computer_mcp_config_get, computer_mcp_config_set, computer_mcp_test,
    computer_permission_request, computer_rename, computer_revoke, computer_set_update_policy,
    computer_ssh_create, computer_ssh_probe, computer_ssh_update, computer_stop, computer_update,
    computer_wake, desktop_usage, list_computers,
};
pub(crate) use control::{control_decide, control_release};
pub(crate) use file_quota::{FileQuota, FileReservation};
#[cfg(test)]
use mcp::mcp_view;
use mcp::{
    bot_mcp, mcp_add, mcp_connect, mcp_list, mcp_preview_url, mcp_reader_reachable, mcp_remove,
};
pub(crate) use mcp_tools::McpToolsCache;
use mcp_tools::mcp_tools;
#[cfg(test)]
use neha_bot::run::ExposedMcpTool;
pub(crate) use neha_bot::run::McpCatalog;
#[cfg(test)]
use neha_bot::run::RunLog;
#[cfg(test)]
use neha_bot::run::RunRecorder;
#[cfg(test)]
pub(crate) use neha_bot::run::allows_silent;
#[cfg(test)]
use neha_bot::run::resumed_access;
#[cfg(test)]
use neha_bot::run::{Compactor, PromptParts};
#[cfg(test)]
use neha_bot::run::{PendingRun, RecoveryPlan};
#[cfg(test)]
use neha_bot::run::{
    REPLAYED_MEMORY_RESULT, a_write_can_be_verified, append_replay, is_memory_call, is_plan_call,
    recorded_model_name,
};
#[cfg(test)]
use neha_loop::RunOutcome;
#[cfg(test)]
use neha_loop::model::Role as LoopRole;
#[cfg(test)]
use neha_loop::{RecordedCall as LoopCall, VaultAnswer};
use notifications::{notification_list, notification_mute, presence_report};
#[cfg(feature = "test-support")]
pub(crate) use oauth_sign_in::SIGN_IN_REPLACED;
#[cfg(test)]
pub(crate) use oauth_sign_in::complete_sign_in;
#[cfg(test)]
use oauth_sign_in::{PendingExchange, callback_path_matches, loopback_redirect_base};
pub(crate) use oauth_sign_in::{
    PendingSignIn, SIGN_IN_CALLBACK_PATH, SIGN_IN_CANCELLED, SIGN_IN_EXPIRED, SIGN_IN_INCOMPLETE,
    SIGN_IN_TTL, SignInCommit, SignInStatus, SignInWrites, accepts_response_issuer,
    exchange_and_commit, sweep_sign_ins,
};
use oauth_sign_in::{mcp_sign_in_finish, mcp_sign_in_start, mcp_sign_in_status};
pub(crate) use page::public_link_token_hash;
use page::{
    library_pin_set, page_delete, page_library, page_public_link_enable, page_public_link_revoke,
    page_rename, page_sharing, page_show,
};
#[cfg(test)]
use plugins::{
    MAX_REPORT_SKIPPED_LINE_BYTES, MAX_REPORT_SKIPPED_LINES, bound_skipped, install_read,
    read_index_package, unpinned_plugin_install_for_test, view_outcome,
};
use plugins::{
    plugin_browse, plugin_detail, plugin_install, plugin_install_index, plugin_install_url,
    plugin_list, plugin_preview, plugin_preview_index, plugin_preview_url, plugin_remove,
    plugin_set_enabled, public_directory_search,
};
use provider_metadata::{
    catalog_search, catalog_show, model_reset, model_set, model_set_enabled, provider_add,
    provider_connect, provider_preview, provider_refresh, provider_test,
};
use providers::{
    catalog_list, catalog_refresh, catalog_status, model_default, model_list, provider_edit,
    provider_list, provider_remove,
};
use search::search;
use skill::{bot_skill, skill_add, skill_detail, skill_remove, skill_update, skills_list};
use skill_save::{skill_draft_confirm, skill_draft_dismiss, skill_draft_show, skill_save_undo};
#[cfg(test)]
use vault::vault_entry_readable;
use vault::{
    vault_decline, vault_list_json, vault_listing, vault_remove, vault_replace, vault_set,
    vault_submit, vault_update,
};

const RESULT_RUNNING: &str = "running";
pub(crate) const RESULT_QUEUED: &str = "queued";
const RUN_POLL: Duration = Duration::from_millis(100);
/// The result budget that leaves room for the WebSocket frame around it.
pub(crate) const MAX_COMMAND_RESULT_BYTES: usize = neha::surface::MAX_FRAME_BYTES - 4096;

/// Refuses a command result that cannot fit one WebSocket frame.
pub(crate) fn ensure_result_size(result: &Value, message: &str) -> Result<(), ApiError> {
    let bytes = serde_json::to_vec(result).map_err(|_| ApiError::internal("bad command result"))?;
    if bytes.len() > MAX_COMMAND_RESULT_BYTES {
        return Err(ApiError::invalid_argument(message));
    }

    Ok(())
}

/// The answer one MCP call gives when its content hides the credential.
///
/// The same sentence covers every shape that can hide it (an image's bytes, a
/// resource's decoded blob), so a caller cannot tell which block did it.
pub(crate) const MCP_CREDENTIAL_REFUSAL: &str =
    "the MCP server's answer carried its credential, so nothing was recorded";
/// The answer one MCP call gives when its content hides a Vault value.
///
/// A binary payload cannot be redacted, so an answer that carries one is
/// refused whole instead of being staged with a Card that could publish it.
pub(crate) const MCP_VAULT_REFUSAL: &str =
    "the MCP server's answer carried a Vault value, so nothing was recorded";
/// What a command wrote and whether work follows.
pub struct Outcome {
    /// The cursor of the command's last event.
    pub committed: Option<Seq>,
    /// The result to confirm now, when no work follows.
    pub result: Value,
    /// The Bots whose queues this command woke.
    pub queued: Vec<Id>,
    /// The events this command just wrote.
    pub events: Vec<Event>,
}

/// A File a client sends to a Chat.
pub struct FileUpload {
    /// Its name.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// Its bytes.
    pub bytes: bytes::Bytes,
}

/// The Space connections one command handler reads and writes through.
pub struct CommandContext<'a> {
    /// The record.
    pub store: &'a ProjectedStore,
    /// The in-process projection.
    pub state: neha_record::state::StateRef<'a>,
    /// Process-local state shared by this Space's commands and Run pumps.
    pub(crate) runtime: &'a SharedRuntime,
    /// The configuration values this running Space uses.
    pub config: &'a SpaceConfig,
    /// The path root for a process-local Hosted Computer sandbox; absent for a
    /// Worker-backed or containerized Space.
    pub(crate) local_hosted: Option<&'a LocalSandboxRoot>,
    /// The File store.
    pub blobs: &'a Blobs,
    /// The Provider keys.
    pub secrets: &'a Secrets,
    /// The Space's external chat connections, when this command runs in a
    /// Space server (tests and fixtures may not build the channel state).
    pub(crate) channels: Option<&'a crate::channel::Channels>,
    /// Accounts, device tokens, and pairings.
    pub identity: &'a Identity,
    /// The live Computer channels.
    pub links: &'a ComputerLinks,
    /// The process sessions this Space runs itself, for a Hosted Computer.
    pub(crate) processes: std::sync::Arc<neha_bot::process_sessions::ProcessSessions>,
    /// Concrete in-process process managers, keyed by Computer.
    pub(crate) local_process_managers: &'a crate::commands::bot_ports::SpaceProcessManagers,
    /// The Space's SSH connections, one per SSH Computer.
    pub(crate) ssh: &'a neha_ssh::SshPool,
    /// The screens clients are watching.
    pub screens: &'a crate::screens::Screens,
    /// Live desktop leases and session time zones.
    pub presence: &'a crate::presence::Presence,
    /// The WebSocket connection this command arrived on.
    pub connection: Id,
    /// The Space's pairing attempts.
    pub pairings: &'a tokio::sync::Mutex<PairingAttempts>,
    /// The command-plane locks, in the one global order.
    pub(crate) locks: &'a Locks,
    /// Whether the caller already holds the management lock.
    pub(crate) management_held: bool,
    /// Whether the caller already holds the library lock.
    pub(crate) library_held: bool,
    /// Where this Space runs Hosted Computers. It changes how a Hosted
    /// Computer is created and how its online state is reported, not the
    /// record.
    pub(crate) hosted: crate::computer::HostedBackend,
    /// The deployment topology this Space runs under.
    ///
    /// A Local deployment runs on its Owner's own machine, so a Space with no
    /// Hosted sandbox may record that machine as the Owner's default Computer.
    pub(crate) deployment: crate::config::DeploymentMode,
    /// The worker runtime, when this Space runs managed Desktops.
    pub worker: Option<&'a crate::workers::WorkerRuntime>,
    /// Bills worker-backed Hosted Computer sessions, when this Space runs Workers.
    pub(crate) compute_meter: Option<&'a Arc<crate::compute_meter::ComputeMeter>>,
    /// Successful MCP tool listings, shared by every command connection.
    pub(crate) mcp_tools: &'a McpToolsCache,
    /// The run queue. A command that changes a Bot's authority takes the Bot's
    /// admit lock, so its read and its event cannot interleave with a run
    /// start's read and event: the record's order then decides which access a
    /// run pins.
    pub(crate) runs: &'a neha_bot::run::RunQueue,
    /// The pump handles a reset wakes once its mark is gone.
    ///
    /// Only the HTTP server's context carries them: a reset command always
    /// enters there, and the handles are a cheap clone of the pump's own.
    pub(crate) run_wake: Option<Arc<neha_bot::run::RunDeps>>,
    /// The clock and limit for unattended waiting requests.
    pub(crate) expiry: neha_bot::expiry::Expiry,
    /// Automation limits and serialized firing decisions.
    pub(crate) automation: &'a neha_bot::automation::AutomationControl,
    /// The live event stream a command may broadcast on.
    pub events: &'a tokio::sync::broadcast::Sender<Event>,
    /// Tells the sockets a command ended their session.
    pub revocations: &'a tokio::sync::broadcast::Sender<Id>,
    /// The models.dev catalog and its cache.
    pub catalog: &'a CatalogStore,
    /// The package indexes this Space has read, with when.
    ///
    /// The field keeps its original public name for source compatibility.
    pub plugin_indexes: &'a crate::package_index::PackageIndexCache,
    /// The browser sign-ins the Space is waiting on, by sign-in.
    pub(crate) signins: &'a tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    /// The OAuth client that plans and finishes a browser sign-in.
    pub oauth: &'a crate::oauth::OAuthClient,
    /// The origin the browser client uses to reach this Space.
    pub browser_origin: String,
    /// The external HTTPS origin the deployment serves this Space on, when
    /// one is configured. A Local Space may serve both its loopback origin
    /// and this one, and a Computer pairs through this one.
    pub external_origin: Option<String>,
    /// The Control Plane authority every Space uses.
    pub authority: &'a dyn crate::seam::SessionAuthority,
    /// This Space's Control Plane directory seam.
    pub(crate) directory: &'a dyn crate::seam::SpaceDirectory,
    /// The immutable identifier of this Space.
    pub(crate) space_id: &'a str,
    /// The command plane this context belongs to.
    ///
    /// A handler reaches a shared helper that owns assembled handles — the
    /// lightweight read-only LLM assist and its suggestion cache — through
    /// this one owner instead of copying those handles into every context.
    pub(crate) plane: &'a CommandPlane,
    /// Deployment hosted Models and Space credit accounting, when this Space
    /// runs under a Control Plane that hosts Models.
    pub(crate) models: Option<&'a Arc<dyn crate::seam::DelegatedModels>>,
    /// The Control Plane's Deployment plugin settings seam, when this Space
    /// runs under a Hosting process.
    pub(crate) deployment_plugins: Option<&'a Arc<dyn crate::seam::DeploymentPlugins>>,
    /// The Deployment's feature flag seam, when this Space runs under Hosting.
    pub(crate) deployment_flags: Option<&'a Arc<dyn crate::seam::DeploymentFlags>>,
    /// Per-Space in-memory tracker for active in-flight Model call reservations.
    pub(crate) quota_reservations: &'a Arc<neha_record::billing::QuotaReservations>,
}

impl<'a> CommandContext<'a> {
    /// Reads the Deployment's current plugin settings and OAuth clients.
    ///
    /// Falls back to this Space's startup configuration when no Control Plane
    /// seam is installed.
    pub(crate) async fn deployment_plugins(
        &self,
    ) -> Result<crate::seam::DeploymentPluginSnapshot, ApiError> {
        crate::seam::deployment_plugin_snapshot(self.deployment_plugins, self.config).await
    }

    /// Returns the effective deployment feature flag ruleset.
    pub(crate) fn deployment_flags(&self) -> Arc<neha::flags::FlagRuleSet> {
        crate::seam::effective_flag_ruleset(self.deployment_flags, self.config)
    }

    /// Returns the parsed Space identifier and Deployment Models seam, when
    /// this Space runs under a Control Plane that hosts Models.
    pub(crate) fn delegated_models(
        &self,
    ) -> Option<(Id, &'a Arc<dyn crate::seam::DelegatedModels>)> {
        let models = self.models?;
        let space_id = self.space_id.parse::<Id>().ok()?;
        Some((space_id, models))
    }

    /// Returns the Hosted Compute meter when this Space bills worker time.
    pub(crate) fn compute_meter(&self) -> Option<&'a Arc<crate::compute_meter::ComputeMeter>> {
        self.compute_meter
    }
}

/// The command a write answers: who asks, and the fingerprint the record
/// keeps for a retry.
///
/// Every handler that records an event takes these four together, so they
/// travel as one value instead of four arguments that end in the same order
/// everywhere.
pub(crate) struct CommandEnvelope<'a> {
    pub(crate) context: &'a CommandContext<'a>,
    pub(crate) account: &'a Account,
    pub(crate) command_id: Id,
    pub(crate) fingerprint: String,
}

impl From<neha_record::conversation::Error> for ApiError {
    fn from(error: neha_record::conversation::Error) -> Self {
        match error {
            neha_record::conversation::Error::NotFound(message) => ApiError::not_found(message),
            neha_record::conversation::Error::InvalidArgument(message) => {
                ApiError::invalid_argument(message)
            }
        }
    }
}

impl From<BotError> for ApiError {
    fn from(error: BotError) -> Self {
        match error {
            BotError::Internal => ApiError::internal(""),
            BotError::InvalidArgument(message) => ApiError::invalid_argument(message),
            BotError::NotFound(message) => ApiError::not_found(message),
            BotError::Forbidden(message) => ApiError::forbidden(message),
            BotError::Conflict(message) => ApiError::conflict(message),
            BotError::Unavailable(message) => ApiError::unavailable(message),
            BotError::IdempotencyConflict(message) => ApiError::idempotency_conflict(message),
            BotError::UnsupportedVersion(message) => ApiError::unsupported_version(message),
        }
    }
}

/// How a WebSocket command is dispatched on one connection.
///
/// Exhaustive over [`CommandCall`] so every newly added command must be
/// classified explicitly:
/// - [`Self::FastRead`]: fast local state/DB read commands that execute
///   concurrently up to `MAX_CONCURRENT_READ_COMMANDS` and drain before any
///   subsequent [`Self::Serial`] command (`R -> W` causal ordering).
/// - [`Self::SlowProbe`]: read-only commands performing outbound HTTP, SSH,
///   LLM, MCP, or remote probes; isolated in a bounded background set so they
///   never head-of-line block fast reads, heartbeats, or mutations.
/// - [`Self::Serial`]: mutating commands, commands with per-connection
///   ordering guarantees (`PresenceReport`), and commands writing side-channel
///   state (`DigestAck`, `BotTemplatePreview`, `BotTemplateExport`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchClass {
    FastRead,
    SlowProbe,
    Serial,
}

/// Classifies one WebSocket [`CommandCall`] for connection dispatch.
pub(crate) fn dispatch_class(command: &CommandCall) -> DispatchClass {
    match command {
        CommandCall::ComputerMcpTest { .. }
        | CommandCall::ProviderPreview(_)
        | CommandCall::ProviderTest(_)
        | CommandCall::ComputerSshProbe(_)
        | CommandCall::ChatSuggestions { .. }
        | CommandCall::DigestSnapshot { .. }
        | CommandCall::WebSearchTest { .. }
        | CommandCall::McpPreviewUrl(_)
        | CommandCall::McpTools { .. }
        | CommandCall::McpOAuthInfo { .. }
        | CommandCall::PluginPreview { .. }
        | CommandCall::PluginBrowse { .. }
        | CommandCall::PluginPreviewIndex { .. }
        | CommandCall::PluginPreviewUrl(_)
        | CommandCall::PublicDirectorySearch { .. }
        | CommandCall::BackgroundProcessInspect(_) => DispatchClass::SlowProbe,

        CommandCall::NotificationList
        | CommandCall::PreferenceList
        | CommandCall::AutomationList { .. }
        | CommandCall::AutomationHistory { .. }
        | CommandCall::CatalogList
        | CommandCall::CatalogShow { .. }
        | CommandCall::CatalogSearch(_)
        | CommandCall::CatalogStatus
        | CommandCall::ProviderList
        | CommandCall::ModelList
        | CommandCall::UsageSummary(_)
        | CommandCall::QuotaStatus
        | CommandCall::SpaceQuotaGet
        | CommandCall::ComputerList
        | CommandCall::BackgroundProcessList(_)
        | CommandCall::ComputerCapabilities
        | CommandCall::ComputerAdminInventory
        | CommandCall::BotList
        | CommandCall::BotShow { .. }
        | CommandCall::BotTemplateStatus { .. }
        | CommandCall::BotTempChatStatus { .. }
        | CommandCall::ChatList
        | CommandCall::ConversationList
        | CommandCall::GroupList
        | CommandCall::GroupShow { .. }
        | CommandCall::GroupThreadsList { .. }
        | CommandCall::TaskList { .. }
        | CommandCall::TaskShow { .. }
        | CommandCall::BoardLibrary { .. }
        | CommandCall::BoardList { .. }
        | CommandCall::BoardShow { .. }
        | CommandCall::FileList { .. }
        | CommandCall::PageShow { .. }
        | CommandCall::PageLibrary { .. }
        | CommandCall::ChatRead { .. }
        | CommandCall::ConversationRead { .. }
        | CommandCall::Search { .. }
        | CommandCall::RunShow { .. }
        | CommandCall::RunList { .. }
        | CommandCall::RunTrace { .. }
        | CommandCall::RunItemDetail { .. }
        | CommandCall::SubagentList { .. }
        | CommandCall::SubagentShow { .. }
        | CommandCall::AttentionList
        | CommandCall::ApprovalList { .. }
        | CommandCall::QuestionList { .. }
        | CommandCall::RuleList { .. }
        | CommandCall::SkillList { .. }
        | CommandCall::SkillDetail { .. }
        | CommandCall::SkillDraftShow(_)
        | CommandCall::McpList
        | CommandCall::PluginDetail { .. }
        | CommandCall::PluginList
        | CommandCall::MemoryList { .. }
        | CommandCall::VaultList { .. }
        | CommandCall::UserList
        | CommandCall::SpaceSettings
        | CommandCall::SpaceInfo
        | CommandCall::FeatureFlags
        | CommandCall::WebSearchGet
        | CommandCall::ReadStateList => DispatchClass::FastRead,

        CommandCall::NotificationMute { .. }
        | CommandCall::PreferenceSet { .. }
        | CommandCall::PreferenceApprovalModeSet { .. }
        | CommandCall::ApprovalExceptionAdd { .. }
        | CommandCall::ApprovalExceptionRemove { .. }
        | CommandCall::ApprovalExceptionToggle { .. }
        | CommandCall::SpaceReviewModelSet { .. }
        | CommandCall::PresenceReport { .. }
        | CommandCall::ReadMark { .. }
        | CommandCall::ReadMarkUnread { .. }
        | CommandCall::ReadMarkAllThreads { .. }
        | CommandCall::AutomationCreate(_)
        | CommandCall::AutomationUpdate(_)
        | CommandCall::AutomationRemove { .. }
        | CommandCall::AutomationRun { .. }
        | CommandCall::ProviderAdd(_)
        | CommandCall::ProviderConnect(_)
        | CommandCall::ProviderRefresh { .. }
        | CommandCall::ProviderEdit(_)
        | CommandCall::ProviderRemove { .. }
        | CommandCall::CatalogRefresh
        | CommandCall::ModelDefault { .. }
        | CommandCall::ModelSet(_)
        | CommandCall::ModelSetEnabled(_)
        | CommandCall::ModelReset { .. }
        | CommandCall::SpaceQuotaDefaultSet(_)
        | CommandCall::SpaceQuotaMemberSet(_)
        | CommandCall::ComputerAdd { .. }
        | CommandCall::BackgroundProcessStop(_)
        | CommandCall::ComputerCreate(_)
        | CommandCall::ComputerUpdate(_)
        | CommandCall::ComputerSetUpdatePolicy { .. }
        | CommandCall::ComputerApplyUpdate { .. }
        | CommandCall::ComputerExecutionPolicySet { .. }
        | CommandCall::ComputerPermissionRequest { .. }
        | CommandCall::ComputerMcpConfigGet { .. }
        | CommandCall::ComputerMcpConfigSet { .. }
        | CommandCall::ComputerRename { .. }
        | CommandCall::ComputerReset { .. }
        | CommandCall::ComputerRevoke { .. }
        | CommandCall::ComputerGrantAdd { .. }
        | CommandCall::ComputerGrantRemove { .. }
        | CommandCall::ComputerWake { .. }
        | CommandCall::ComputerStop { .. }
        | CommandCall::ComputerAdminStop { .. }
        | CommandCall::ComputerDelete { .. }
        | CommandCall::ComputerSshCreate(_)
        | CommandCall::ComputerSshUpdate(_)
        | CommandCall::BotCreate(_)
        | CommandCall::BotUpdate(_)
        | CommandCall::BotSharing { .. }
        | CommandCall::BotDelete { .. }
        | CommandCall::BotMove { .. }
        | CommandCall::BotTemplatePreview { .. }
        | CommandCall::BotTemplateExport { .. }
        | CommandCall::BotTemplateImport(_)
        | CommandCall::BotTemplatePublish { .. }
        | CommandCall::BotTemplateRevoke { .. }
        | CommandCall::BotTempChatCreate { .. }
        | CommandCall::BotTempChatRevoke { .. }
        | CommandCall::GroupCreate(_)
        | CommandCall::GroupUpdate(_)
        | CommandCall::GroupGrantSet { .. }
        | CommandCall::GroupGrantRevoke { .. }
        | CommandCall::GroupBotSubscribe { .. }
        | CommandCall::GroupMemberAdd { .. }
        | CommandCall::GroupMemberRemove { .. }
        | CommandCall::GroupLeave { .. }
        | CommandCall::GroupArchive { .. }
        | CommandCall::GroupDelete { .. }
        | CommandCall::TaskCreate { .. }
        | CommandCall::TaskPromote { .. }
        | CommandCall::TaskUpdate { .. }
        | CommandCall::TaskSetState { .. }
        | CommandCall::TaskCancel { .. }
        | CommandCall::TaskReopen { .. }
        | CommandCall::BoardCreate { .. }
        | CommandCall::BoardGrantSet { .. }
        | CommandCall::BoardGrantRevoke { .. }
        | CommandCall::BoardArchive { .. }
        | CommandCall::BoardCanvasSave { .. }
        | CommandCall::BoardFileDelete { .. }
        | CommandCall::BoardUpdate { .. }
        | CommandCall::BoardDelete { .. }
        | CommandCall::GroupCanvasSave { .. }
        | CommandCall::ChatOpen { .. }
        | CommandCall::LibraryPinSet { .. }
        | CommandCall::PageSharing { .. }
        | CommandCall::PageRename { .. }
        | CommandCall::PageDelete { .. }
        | CommandCall::PagePublicLinkEnable { .. }
        | CommandCall::PagePublicLinkRevoke { .. }
        | CommandCall::MessageSend(_)
        | CommandCall::RunStop { .. }
        | CommandCall::SubagentStop { .. }
        | CommandCall::DigestAck { .. }
        | CommandCall::ApprovalDecide { .. }
        | CommandCall::QuestionDecide { .. }
        | CommandCall::ControlDecide { .. }
        | CommandCall::ControlRelease { .. }
        | CommandCall::RuleAdd { .. }
        | CommandCall::RuleRemove { .. }
        | CommandCall::SkillAdd(_)
        | CommandCall::SkillUpdate(_)
        | CommandCall::SkillRemove { .. }
        | CommandCall::BotSkillEnable { .. }
        | CommandCall::BotSkillDisable { .. }
        | CommandCall::SkillDraftConfirm(_)
        | CommandCall::SkillDraftDismiss(_)
        | CommandCall::SkillSaveUndo(_)
        | CommandCall::McpAdd(_)
        | CommandCall::McpAppCall(_)
        | CommandCall::McpAppResource(_)
        | CommandCall::McpRemove { .. }
        | CommandCall::McpConnect { .. }
        | CommandCall::McpSignInStart(_)
        | CommandCall::McpSignInStatus { .. }
        | CommandCall::McpSignInFinish { .. }
        | CommandCall::McpOAuthClientSet { .. }
        | CommandCall::McpOAuthClientClear { .. }
        | CommandCall::BotMcpEnable { .. }
        | CommandCall::BotMcpDisable { .. }
        | CommandCall::PluginInstallPinned { .. }
        | CommandCall::PluginInstallIndex { .. }
        | CommandCall::PluginInstallUrl(_)
        | CommandCall::PluginRemove { .. }
        | CommandCall::PluginEnable { .. }
        | CommandCall::PluginDisable { .. }
        | CommandCall::MemorySave { .. }
        | CommandCall::MemoryRemove { .. }
        | CommandCall::VaultSet(_)
        | CommandCall::VaultRemove { .. }
        | CommandCall::VaultSubmit { .. }
        | CommandCall::VaultSubmitScoped(_)
        | CommandCall::VaultDecline { .. }
        | CommandCall::VaultUpdate(_)
        | CommandCall::VaultReplace { .. }
        | CommandCall::LabsSet(_)
        | CommandCall::SpaceUpdate { .. }
        | CommandCall::SpaceQuotasUpdate { .. }
        | CommandCall::UserSetRole { .. }
        | CommandCall::SpaceWebSearchSet { .. }
        | CommandCall::PersonalWebSearchSet { .. }
        | CommandCall::UserTransfer { .. } => DispatchClass::Serial,
    }
}

/// Runs one command for an account.
pub async fn execute(
    context: &CommandContext<'_>,
    account: &Account,
    session: &crate::identity::Session,
    command_id: Id,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    // A test build checks the handler's answer against the command's declared
    // result type, so a shape that drifted from the client's map fails the test
    // that exercised it instead of reaching a browser.
    #[cfg(any(test, feature = "test-support"))]
    let command_name = responses::command_name(&command);
    let outcome = {
        #[cfg(debug_assertions)]
        {
            // The one command entry: a task that reaches a handler outside an
            // already-seeded socket, HTTP request, or pump enters its own root
            // here. The handler's future is large, so it is boxed to keep the
            // debug lock-order scope out of the test runner's stack budget.
            command_root(Box::pin(execute_inner(
                context, account, session, command_id, command,
            )))
            .await
        }
        #[cfg(not(debug_assertions))]
        {
            // A release build compiles the lock-order guard out, so the command
            // takes the direct path with no extra allocation.
            execute_inner(context, account, session, command_id, command).await
        }
    };
    #[cfg(any(test, feature = "test-support"))]
    if let (Some(name), Ok(outcome)) = (command_name.as_deref(), &outcome) {
        responses::validate(name, &outcome.result);
    }
    outcome
}

async fn execute_inner(
    context: &CommandContext<'_>,
    account: &Account,
    session: &crate::identity::Session,
    command_id: Id,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    let (account, fingerprint) = admission::admit(context, account, command_id, &command).await?;
    let account = &account;
    // The only authority for a Message's external channel attribution is the
    // Session the inbound channel authenticated, never Wire input. The backend
    // gate keeps an N-1 reader from decoding a field it refuses during a
    // rolling upgrade; the attribution waits for `--contract`.
    let source_channel = match session.channel_kind {
        Some(kind)
            if context
                .store
                .message_source_channel_writable()
                .await
                .map_err(store_error)? =>
        {
            Some(kind)
        }
        _ => None,
    };
    let ui_interaction = ui_interaction_kind(&command);

    let outcome = match command {
        CommandCall::NotificationList => notification_list(context, account),
        CommandCall::NotificationMute { scope, muted } => {
            notification_mute(context, account, command_id, fingerprint, scope, muted).await
        }
        CommandCall::PreferenceList => preferences::preference_list(context, account).await,
        CommandCall::PreferenceSet { in_flight_mode } => {
            preferences::preference_set(context, account, command_id, fingerprint, in_flight_mode)
                .await
        }
        CommandCall::PreferenceApprovalModeSet { approval_mode } => {
            preferences::preference_set_approval_mode(
                context,
                account,
                command_id,
                fingerprint,
                approval_mode,
            )
            .await
        }
        CommandCall::ApprovalExceptionAdd { effect, text } => {
            approval_exceptions::add(context, account, command_id, fingerprint, effect, text).await
        }
        CommandCall::ApprovalExceptionRemove { id } => {
            approval_exceptions::remove(context, account, command_id, fingerprint, id).await
        }
        CommandCall::ApprovalExceptionToggle { id, enabled } => {
            approval_exceptions::toggle(context, account, command_id, fingerprint, id, enabled)
                .await
        }
        CommandCall::SpaceReviewModelSet { model } => {
            preferences::space_review_model_set(context, account, command_id, fingerprint, model)
                .await
        }
        CommandCall::WebSearchGet => web_search::web_search_get(context, account).await,
        CommandCall::WebSearchTest { personal } => {
            web_search::web_search_test(context, account, personal).await
        }
        CommandCall::SpaceWebSearchSet {
            config,
            api_key,
            clear_api_key,
        } => {
            web_search::space_web_search_set(
                context,
                account,
                command_id,
                fingerprint,
                config,
                api_key,
                clear_api_key,
            )
            .await
        }
        CommandCall::PersonalWebSearchSet {
            config,
            api_key,
            clear_api_key,
        } => {
            web_search::personal_web_search_set(
                context,
                account,
                command_id,
                fingerprint,
                config,
                api_key,
                clear_api_key,
            )
            .await
        }
        CommandCall::PresenceReport {
            active,
            conversation,
            thread,
        } => presence_report(context, account, active, conversation, thread),
        CommandCall::ReadStateList => read_state::read_state_list(context, account).await,
        CommandCall::ReadMark {
            conversation,
            thread,
            seq,
        } => read_state::read_mark(context, account, conversation, thread, seq).await,
        CommandCall::ReadMarkUnread {
            conversation,
            thread,
            unread,
        } => read_state::read_mark_unread(context, account, conversation, thread, unread).await,
        CommandCall::ReadMarkAllThreads { conversation } => {
            read_state::read_mark_all_threads(context, account, conversation).await
        }
        CommandCall::AutomationList { bot } => automation_list(context, account.id, bot),
        CommandCall::SubagentList { chat, limit } => {
            crate::commands::subagents::list(context, account, chat, limit).await
        }
        CommandCall::SubagentShow { subagent } => {
            crate::commands::subagents::show(context, account, subagent).await
        }
        CommandCall::SubagentStop { subagent } => {
            crate::commands::subagents::stop(context, account, command_id, fingerprint, subagent)
                .await
        }
        CommandCall::AutomationCreate(arguments) => {
            automation_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::AutomationUpdate(arguments) => {
            automation_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::AutomationRemove { work } => {
            automation_remove(context, account, command_id, fingerprint, work).await
        }
        CommandCall::AutomationRun { work } => {
            automation_run(context, account, command_id, fingerprint, work).await
        }
        CommandCall::AutomationHistory { work, limit } => {
            automation_history(context, account.id, work, limit).await
        }
        CommandCall::ProviderAdd(arguments) => {
            provider_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderConnect(arguments) => {
            provider_connect(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderRefresh { provider } => {
            provider_refresh(context, account, command_id, fingerprint, provider).await
        }
        CommandCall::ProviderEdit(arguments) => {
            provider_edit(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderRemove { provider } => {
            provider_remove(context, account, command_id, fingerprint, provider).await
        }
        CommandCall::CatalogList => catalog_list(context).await,
        CommandCall::CatalogShow { vendor, protocol } => {
            catalog_show(context, vendor, protocol).await
        }
        CommandCall::CatalogSearch(search) => {
            catalog_search(context, search.query, search.protocol, search.limit).await
        }
        CommandCall::CatalogStatus => catalog_status(context).await,
        CommandCall::CatalogRefresh => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin refreshes the catalog"));
            }
            catalog_refresh(context, account, command_id, fingerprint).await
        }
        CommandCall::ProviderList => provider_list(context, account).await,
        CommandCall::ModelList => model_list(context, account).await,
        CommandCall::ModelDefault { model } => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin sets the default Model"));
            }
            model_default(context, account, command_id, fingerprint, model).await
        }
        CommandCall::ModelSet(set) => {
            model_set(context, account, command_id, fingerprint, set).await
        }
        CommandCall::ModelSetEnabled(set) => {
            model_set_enabled(context, account, command_id, fingerprint, set).await
        }
        CommandCall::ModelReset { model, fields } => {
            model_reset(context, account, command_id, fingerprint, model, fields).await
        }
        CommandCall::ProviderPreview(preview) => {
            let allow_personal = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?
                .allow_personal_providers();
            if !account.is_admin && !allow_personal {
                return Err(ApiError::forbidden("only the Admin previews a Provider"));
            }
            provider_preview(context, preview).await
        }
        CommandCall::ProviderTest(test) => provider_test(context, account, test).await,
        CommandCall::ComputerAdd {
            code,
            grant_primary,
        } => {
            computer_add(
                context,
                account,
                command_id,
                fingerprint,
                code,
                grant_primary.unwrap_or(true),
            )
            .await
        }
        CommandCall::ComputerList => list_computers(context, account.id).await,
        CommandCall::BackgroundProcessList(filter) => {
            processes::background_process_list(context, account.id, filter).await
        }
        CommandCall::BackgroundProcessInspect(request) => {
            processes::background_process_inspect(context, account.id, request).await
        }
        CommandCall::BackgroundProcessStop(request) => {
            processes::background_process_stop(context, account.id, request).await
        }
        CommandCall::ComputerCreate(arguments) => {
            computer_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerUpdate(arguments) => {
            computer_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerExecutionPolicySet { computer, policy } => {
            computer_execution_policy_set(
                context,
                account,
                command_id,
                fingerprint,
                computer,
                policy,
            )
            .await
        }
        CommandCall::ComputerSetUpdatePolicy { computer, policy } => {
            computer_set_update_policy(context, account, command_id, fingerprint, computer, policy)
                .await
        }
        CommandCall::ComputerApplyUpdate { computer } => {
            computer_apply_update(context, account, computer).await
        }
        CommandCall::ComputerPermissionRequest {
            computer,
            permission,
            open_settings,
        } => {
            computer_permission_request(context, account, computer, permission, open_settings).await
        }
        CommandCall::ComputerMcpConfigGet { computer } => {
            computer_mcp_config_get(context, account, computer).await
        }
        CommandCall::ComputerMcpConfigSet { computer, servers } => {
            let servers = servers.into_iter().map(Into::into).collect();
            computer_mcp_config_set(context, account, computer, servers).await
        }
        CommandCall::ComputerMcpTest { computer, server } => {
            computer_mcp_test(context, account, computer, server).await
        }
        CommandCall::ComputerRename { computer, name } => {
            computer_rename(context, account, command_id, fingerprint, computer, name).await
        }
        CommandCall::ComputerReset { computer } => {
            computer_reset(context, account, command_id, fingerprint, computer).await
        }
        CommandCall::ComputerRevoke { computer } => {
            computer_revoke(context, account, computer).await
        }
        CommandCall::ComputerGrantAdd { computer, bot } => {
            computer_grant_add(
                context,
                account,
                command_id,
                fingerprint,
                computer,
                bot,
                true,
            )
            .await
        }
        CommandCall::ComputerGrantRemove { computer, bot } => {
            computer_grant_remove(context, account, command_id, fingerprint, computer, bot).await
        }
        CommandCall::ComputerCapabilities => computer_capabilities(context, account).await,
        CommandCall::ComputerWake { computer } => computer_wake(context, account, computer).await,
        CommandCall::ComputerStop { computer } => computer_stop(context, account, computer).await,
        CommandCall::ComputerAdminInventory => computer_admin_inventory(context, account),
        CommandCall::ComputerAdminStop { computer } => {
            computer_admin_stop(context, account, computer).await
        }
        CommandCall::ComputerDelete { computer } => {
            computer_delete(context, account, command_id, fingerprint, computer).await
        }
        CommandCall::ComputerSshProbe(arguments) => {
            computer_ssh_probe(context, account, arguments).await
        }
        CommandCall::ComputerSshCreate(arguments) => {
            computer_ssh_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerSshUpdate(arguments) => {
            computer_ssh_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotCreate(arguments) => {
            bot_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotMove { bot, computer } => {
            bot_move(context, account, command_id, fingerprint, bot, computer).await
        }
        CommandCall::BotUpdate(arguments) => {
            bot_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotSharing(arguments) => {
            bot_sharing(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::BotDelete { bot } => {
            bot_delete(context, account, command_id, fingerprint, bot).await
        }
        CommandCall::BotList => bot_list(context, account).await,
        CommandCall::BotShow { bot } => bot_show(context, account, bot).await,
        CommandCall::BotTemplateExport(arguments) => {
            bot_template::bot_template_export(context, account, command_id, fingerprint, arguments)
                .await
        }
        CommandCall::BotTemplatePreview(arguments) => {
            bot_template::bot_template_preview(context, account, command_id, fingerprint, arguments)
                .await
        }
        CommandCall::BotTemplateImport(arguments) => {
            bot_template_import::bot_template_import(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTemplatePublish(arguments) => {
            bot_template_link::bot_template_publish(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTemplateStatus(arguments) => {
            bot_template_link::bot_template_status(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTemplateRevoke(arguments) => {
            bot_template_link::bot_template_revoke(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTempChatCreate(arguments) => {
            bot_temp_chat_link::bot_temp_chat_create(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTempChatStatus(arguments) => {
            bot_temp_chat_link::bot_temp_chat_status(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::BotTempChatRevoke(arguments) => {
            bot_temp_chat_link::bot_temp_chat_revoke(
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::ChatList => chat_list(context, account).await,
        CommandCall::ConversationList => conversation_list(context, account).await,
        CommandCall::GroupCreate(arguments) => {
            group_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::GroupUpdate(arguments) => {
            group_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::GroupList => group_list(context, account).await,
        CommandCall::GroupShow { group } => group_show(context, account, group),
        CommandCall::GroupGrantSet {
            group,
            principal,
            role,
        } => {
            group_grant_set(
                context,
                account,
                command_id,
                fingerprint,
                group,
                principal,
                role,
            )
            .await
        }
        CommandCall::GroupGrantRevoke { group, principal } => {
            group_grant_revoke(context, account, command_id, fingerprint, group, principal).await
        }
        CommandCall::GroupBotSubscribe {
            group,
            bot,
            subscription,
        } => {
            group_bot_subscribe(
                context,
                account,
                command_id,
                fingerprint,
                group,
                bot,
                subscription,
            )
            .await
        }
        CommandCall::GroupThreadsList { group } => {
            group_threads_list(context, account, group).await
        }
        CommandCall::GroupMemberAdd { group, member } => {
            group_member_add(context, account, command_id, fingerprint, group, member).await
        }
        CommandCall::GroupMemberRemove { group, member } => {
            group_member_remove(context, account, command_id, fingerprint, group, member).await
        }
        CommandCall::GroupLeave { group } => {
            group_leave(context, account, command_id, fingerprint, group).await
        }
        CommandCall::GroupDelete { group } => {
            group_delete(context, account, command_id, fingerprint, group).await
        }
        CommandCall::GroupArchive { group, archived } => {
            group_archive(context, account, command_id, fingerprint, group, archived).await
        }
        CommandCall::TaskCreate {
            group,
            title,
            text,
            state,
            start_run,
            assignee,
            tags,
            needs,
            file_ids,
            source_chat,
        } => {
            board::task_create(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                group,
                text,
                assignee,
                tags,
                needs,
                TaskCreateOptions {
                    title,
                    state,
                    start_run: start_run.unwrap_or(false),
                    file_ids: file_ids.unwrap_or_default(),
                    source_chat,
                },
            )
            .await
        }
        CommandCall::TaskPromote {
            message,
            board,
            title,
            state,
            assignee,
            tags,
            needs,
        } => {
            board::task_promote(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                message,
                board,
                title,
                state,
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskUpdate {
            task,
            title,
            clear_title,
            clear_assignee,
            assignee,
            tags,
            needs,
        } => {
            board::task_update(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                task,
                title,
                clear_title.unwrap_or(false),
                clear_assignee.unwrap_or(false),
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskSetState { task, state, title } => {
            board::task_set_state(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                task,
                state,
                title,
            )
            .await
        }
        CommandCall::TaskList {
            group,
            board,
            after_task,
            limit,
        } => board::task_list(context, account, group, board, after_task, limit).await,
        CommandCall::TaskShow { task } => board::task_show(context, account, task).await,
        CommandCall::TaskCancel { task } => {
            board::task_cancel(context, account, command_id, fingerprint, task).await
        }
        CommandCall::TaskReopen { task } => {
            board::task_reopen(context, account, command_id, fingerprint, task).await
        }
        CommandCall::BoardCreate {
            name,
            description,
            users,
            bots,
            claimants,
            tags,
            public,
        } => {
            board::board_create(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                BoardCreateInput {
                    name,
                    description,
                    users,
                    bots,
                    claimants,
                    tags,
                    public,
                },
            )
            .await
        }
        CommandCall::BoardGrantSet {
            board,
            principal,
            role,
        } => {
            board::board_grant(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                principal,
                Some(role),
            )
            .await
        }
        CommandCall::BoardGrantRevoke { board, principal } => {
            board::board_grant(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                principal,
                None,
            )
            .await
        }
        CommandCall::BoardArchive { board, archived } => {
            board::board_archive(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                archived,
            )
            .await
        }
        CommandCall::BoardCanvasSave {
            board,
            expected_revision,
            content,
        } => {
            board::board_canvas_save(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                expected_revision,
                content,
            )
            .await
        }
        CommandCall::BoardLibrary {
            board,
            pages_cursor,
            files_cursor,
            limit,
        } => page::board_library(context, account, board, pages_cursor, files_cursor, limit).await,
        CommandCall::BoardFileDelete { board, file } => {
            board::board_file_delete(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                file,
            )
            .await
        }
        CommandCall::BoardUpdate {
            board,
            name,
            claimants,
            tags,
            description,
            clear_description,
        } => {
            board::board_update(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                name,
                claimants,
                tags,
                description,
                clear_description,
            )
            .await
        }
        CommandCall::BoardDelete { board } => {
            board::board_delete(context, account, command_id, fingerprint, board).await
        }
        CommandCall::BoardList { archived } => board::board_list(context, account, archived),
        CommandCall::BoardShow { board } => board::board_show(context, account, board),
        CommandCall::GroupCanvasSave {
            group,
            expected_revision,
            content,
        } => {
            chats::group_canvas_save(
                context,
                account,
                command_id,
                fingerprint,
                group,
                expected_revision,
                content,
            )
            .await
        }
        CommandCall::ChatOpen { bot } => {
            chat_open(context, account, command_id, fingerprint, bot).await
        }
        CommandCall::FileList {
            chat,
            before_seq,
            limit,
        } => file_list(context, account, chat, before_seq, limit).await,
        CommandCall::PageShow { page } => page_show(context, account, page).await,
        CommandCall::PageLibrary { bot } => page_library(context, account, bot).await,
        CommandCall::PageRename { page, title } => {
            page_rename(context, account, command_id, fingerprint, page, title).await
        }
        CommandCall::PageSharing { page, access } => {
            page_sharing(context, account, command_id, fingerprint, page, access).await
        }
        CommandCall::PageDelete { page } => {
            page_delete(context, account, command_id, fingerprint, page).await
        }
        CommandCall::PagePublicLinkEnable { page } => {
            page_public_link_enable(context, account, command_id, fingerprint, page).await
        }
        CommandCall::PagePublicLinkRevoke { page } => {
            page_public_link_revoke(context, account, command_id, fingerprint, page).await
        }
        CommandCall::LibraryPinSet {
            scope,
            item_kind,
            item_id,
            pinned,
        } => {
            library_pin_set(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                scope,
                item_kind,
                item_id,
                pinned,
            )
            .await
        }
        CommandCall::ChatRead {
            chat,
            from,
            before_seq,
            limit,
            message,
        } => chat_read(context, account, chat, from, before_seq, limit, message).await,
        CommandCall::ConversationRead {
            conversation,
            from,
            thread,
            before_seq,
            limit,
            roots_only,
            message,
        } => {
            conversation_read(
                context,
                account,
                conversation,
                from,
                thread,
                before_seq,
                limit,
                roots_only,
                message,
            )
            .await
        }
        CommandCall::Search(arguments) => {
            let result = search(context, account.id, &arguments).await?;
            Ok(Outcome {
                committed: None,
                result: serde_json::to_value(result).map_err(json_error)?,
                queued: Vec::new(),
                events: Vec::new(),
            })
        }
        CommandCall::MessageSend(arguments) => {
            message_send(
                context,
                account,
                session.id,
                command_id,
                fingerprint,
                arguments,
                source_channel,
            )
            .await
        }
        CommandCall::RunStop { run } => {
            run_stop(context, account, command_id, fingerprint, run).await
        }
        CommandCall::RunShow { run } => run_show(context, account, run).await,
        CommandCall::RunList(arguments) => run_list(context, account, arguments).await,
        CommandCall::RunTrace(arguments) => run_trace(context, account, arguments).await,
        CommandCall::RunItemDetail(arguments) => run_item_detail(context, account, arguments).await,
        CommandCall::AttentionList => attention::attention_list_command(context, account).await,
        CommandCall::ChatSuggestions { bot, locale } => {
            suggestions::chat_suggestions(context, account, bot, locale.as_deref()).await
        }
        CommandCall::DigestSnapshot { locale } => {
            attention::digest_snapshot(context, account, locale.as_deref()).await
        }
        CommandCall::DigestAck { up_to_seq } => {
            attention::digest_ack(context, account, up_to_seq).await
        }
        CommandCall::ApprovalList { chat } => {
            let pending_approvals = context
                .store
                .reader()
                .pending_approvals(chat, false)
                .await
                .map_err(store_error)?;
            read(context.state, |state| {
                let mut shown = Vec::new();
                if chat.is_none_or(|id| state.chats.contains_key(&id)) {
                    shown.extend(
                        pending_approvals
                            .iter()
                            .filter(|view| {
                                view.acting == account.id
                                    && view.decided.is_none()
                                    && !view.expired
                                    && chat.is_none_or(|id| view.chat == id)
                                    && state.runs.get(&view.run).is_some_and(|run| {
                                        run.status == neha_record::state::RunStatus::Waiting
                                    })
                            })
                            .filter(|view| state.chats.contains_key(&view.chat))
                            // A card the account may no longer answer (lost Bot
                            // access) leaves the list instead of showing a
                            // read-only Card whose answer would be refused.
                            .filter(|view| state.approval_refusal(view, account.id).is_none())
                            .map(|view| {
                                serde_json::to_value(state.approval_for_viewer(view, account.id))
                                    .map_err(json_error)
                            })
                            .collect::<Result<Vec<_>, _>>()?,
                    );
                }
                if let Some(group) = chat {
                    if state.is_threaded_container(group) {
                        shown.extend(approval_cards_in(
                            state,
                            group,
                            account.id,
                            &pending_approvals,
                        )?);
                    }
                } else {
                    for id in &state.group_order {
                        if state.reads_group(*id, account.id).is_some() {
                            shown.extend(approval_cards_in(
                                state,
                                *id,
                                account.id,
                                &pending_approvals,
                            )?);
                        }
                    }
                    // Board Runs may need the same approval as a Group Run.
                    for id in state.boards.keys() {
                        if state.reads_board(*id, account.id).is_some() {
                            shown.extend(approval_cards_in(
                                state,
                                *id,
                                account.id,
                                &pending_approvals,
                            )?);
                        }
                    }
                }
                serde_json::to_value(shown).map_err(json_error)
            })
        }
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting,
            outgoing_draft,
        } => {
            approval_decide(
                context,
                account,
                command_id,
                fingerprint,
                approval,
                allow,
                lasting,
                outgoing_draft,
            )
            .await
        }
        CommandCall::QuestionDecide { question, decision } => {
            question_decide(
                context,
                account,
                command_id,
                fingerprint,
                question,
                decision,
                source_channel,
            )
            .await
        }
        CommandCall::QuestionList { conversation } => {
            {
                let state = context
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                if !state.reads_container(conversation, account.id) {
                    return Err(ApiError::not_found("no such Conversation"));
                }
            }
            let views = context
                .store
                .reader()
                .questions_in(conversation, None)
                .await
                .map_err(store_error)?
                .into_iter()
                .map(|view| serde_json::to_value(view).map_err(json_error))
                .collect::<Result<Vec<_>, _>>()?;
            let result = serde_json::to_value(views).map_err(json_error)?;
            Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            })
        }
        CommandCall::ControlDecide {
            run,
            request,
            take_control,
        } => {
            control_decide(
                context,
                account,
                command_id,
                fingerprint,
                run,
                request,
                take_control,
                source_channel,
            )
            .await
        }
        CommandCall::ControlRelease { bot } => {
            control_release(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                source_channel,
            )
            .await
        }
        CommandCall::RuleList { bot } => read(context.state, |state| {
            let rules: Vec<&RuleView> = state
                .rules
                .iter()
                .filter(|rule| {
                    rule.user == account.id || state.owned_bot(rule.bot, account.id).is_some()
                })
                .filter(|rule| bot.is_none_or(|bot| rule.bot == bot))
                .collect();
            let mut shown = Vec::with_capacity(rules.len());
            for rule in rules {
                let mut value = serde_json::to_value(rule).map_err(json_error)?;
                // A script rule names its skill by identifier in the record;
                // a reader shows the name it can check against the library.
                if let Some(skill) = rule.skill {
                    value["skill_name"] = json!(state.skill(skill).map(|view| view.name.clone()));
                }
                if let Some(server) = rule.server {
                    let name = state.mcp(server).map(|view| view.name.clone()).or_else(|| {
                        // A Computer MCP server has no Space record; its
                        // synthetic id is shown by the name the Computer still
                        // reports, exactly as the model sees it.
                        let computer = rule.computer?;
                        context
                            .links
                            .mcp_servers(computer)
                            .into_iter()
                            .find(|known| {
                                neha::computer::computer_mcp_server_id(computer, &known.name)
                                    == server
                            })
                            .map(|known| format!("computer:{}", known.name))
                    });
                    value["server_name"] = json!(name);
                }
                shown.push(value);
            }
            Ok(Value::Array(shown))
        }),
        CommandCall::RuleAdd {
            bot,
            computer,
            effect,
            tool,
            command_prefix,
            path_prefix,
            skill,
            script,
            server,
        } => {
            rule_add(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                bot,
                effect,
                RuleInput {
                    computer,
                    tool,
                    command_prefix,
                    path_prefix,
                    skill,
                    script,
                    server,
                },
            )
            .await
        }
        CommandCall::RuleRemove { rule } => {
            rule_remove(context, account, command_id, fingerprint, rule).await
        }
        CommandCall::McpAdd(arguments) => {
            mcp_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::McpPreviewUrl(request) => mcp_preview_url(context, account, request).await,
        CommandCall::McpList => mcp_list(context, account).await,
        CommandCall::McpTools { server } => mcp_tools(context, account, server).await,
        CommandCall::McpAppCall(arguments) => {
            mcp_app::mcp_app_call(context, account, arguments).await
        }
        CommandCall::McpAppResource(arguments) => {
            mcp_app::mcp_app_resource(context, account, arguments).await
        }
        CommandCall::McpRemove { server } => {
            mcp_remove(context, account, command_id, fingerprint, server).await
        }
        CommandCall::McpConnect { server, credential } => {
            mcp_connect(
                context,
                account,
                command_id,
                fingerprint,
                server,
                credential,
            )
            .await
        }
        CommandCall::McpSignInStart(arguments) => {
            mcp_sign_in_start(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::McpSignInStatus { sign_in } => {
            mcp_sign_in_status(context, account, sign_in).await
        }
        CommandCall::McpSignInFinish {
            sign_in,
            code,
            state,
            path,
            iss,
        } => mcp_sign_in_finish(context, account, sign_in, code, state, path, iss).await,
        CommandCall::McpOAuthClientSet {
            server,
            client_id,
            client_secret,
            scopes,
            auth_method,
            send_resource,
        } => {
            oauth_client::mcp_oauth_client_set(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                server,
                client_id,
                client_secret,
                scopes,
                auth_method,
                send_resource,
            )
            .await
        }
        CommandCall::McpOAuthClientClear { server } => {
            oauth_client::mcp_oauth_client_clear(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                server,
            )
            .await
        }
        CommandCall::McpOAuthInfo { server } => {
            oauth_client::mcp_oauth_info(context, account, server).await
        }
        CommandCall::BotMcpEnable { bot, server } | CommandCall::BotMcpDisable { bot, server } => {
            let enabled = matches!(command, CommandCall::BotMcpEnable { .. });
            bot_mcp(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                server,
                enabled,
            )
            .await
        }
        CommandCall::SkillAdd(arguments) => {
            skill_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillList { bot } => {
            read(context.state, |state| skills_list(state, account.id, bot))
        }
        CommandCall::SkillDetail { skill, script } => {
            skill_detail(context, account, skill, script).await
        }
        CommandCall::SkillUpdate(arguments) => {
            skill_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillRemove { skill } => {
            skill_remove(context, account, command_id, fingerprint, skill).await
        }
        CommandCall::BotSkillEnable { bot, skill }
        | CommandCall::BotSkillDisable { bot, skill } => {
            let enabled = matches!(command, CommandCall::BotSkillEnable { .. });
            bot_skill(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                skill,
                enabled,
            )
            .await
        }
        CommandCall::SkillDraftConfirm(arguments) => {
            skill_draft_confirm(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillDraftDismiss(arguments) => {
            skill_draft_dismiss(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::SkillDraftShow(show) => skill_draft_show(context, account, show.draft).await,
        CommandCall::SkillSaveUndo(arguments) => {
            skill_save_undo(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::PluginInstallPinned { source, digest } => {
            plugin_install(context, account, command_id, fingerprint, source, digest).await
        }
        CommandCall::PluginDetail { plugin } => plugin_detail(context, account, plugin).await,
        CommandCall::PluginPreview { source } => plugin_preview(context, account, source).await,
        CommandCall::PluginBrowse { refresh } => plugin_browse(context, account, refresh).await,
        CommandCall::PluginPreviewIndex { index, name } => {
            plugin_preview_index(context, account, index, name).await
        }
        CommandCall::PluginInstallIndex {
            index,
            name,
            expected_digest,
            expected_source,
            expected_installed_digest,
        } => {
            plugin_install_index(
                context,
                account,
                command_id,
                fingerprint,
                index,
                name,
                expected_digest,
                expected_source,
                expected_installed_digest,
            )
            .await
        }
        CommandCall::PluginPreviewUrl(request) => {
            plugin_preview_url(context, account, request).await
        }
        CommandCall::PluginInstallUrl(request) => {
            plugin_install_url(context, account, command_id, fingerprint, request).await
        }
        CommandCall::PublicDirectorySearch { query } => {
            public_directory_search(context, account, query).await
        }
        CommandCall::PluginList => plugin_list(context, account).await,
        CommandCall::PluginRemove { plugin } => {
            plugin_remove(context, account, command_id, fingerprint, plugin).await
        }
        CommandCall::PluginEnable { plugin } => {
            plugin_set_enabled(context, account, command_id, fingerprint, plugin, true).await
        }
        CommandCall::PluginDisable { plugin } => {
            plugin_set_enabled(context, account, command_id, fingerprint, plugin, false).await
        }
        CommandCall::MemoryList { bot } => {
            {
                let state = context
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                if state.can_use_bot(bot, account.id).is_none() {
                    return Err(ApiError::not_found("no such Bot"));
                }
            }
            let active_memories = context
                .store
                .reader()
                .bot_memories(bot, true)
                .await
                .map_err(store_error)?;
            read(context.state, |state| {
                let bot = state
                    .can_use_bot(bot, account.id)
                    .ok_or_else(|| ApiError::not_found("no such Bot"))?;
                memory_list_with(state, bot, account.id, &active_memories)
            })
        }
        CommandCall::MemorySave {
            bot,
            kind,
            scope,
            scope_id,
            text,
            replaces,
        } => {
            memory_save(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                kind,
                scope,
                scope_id,
                text,
                replaces,
            )
            .await
        }
        CommandCall::MemoryRemove { bot, memory } => {
            memory_remove(context, account, command_id, fingerprint, bot, memory).await
        }
        CommandCall::VaultList { chat } => {
            let requests = match chat {
                Some(chat) => context
                    .store
                    .reader()
                    .vault_requests_in_chat(account.id, chat, None)
                    .await
                    .map_err(store_error)?,
                None => context
                    .store
                    .reader()
                    .pending_vault_requests(Some(account.id), None, false)
                    .await
                    .map_err(store_error)?,
            };
            // The projection is read under the lock; the readable probes query
            // SQLite after it is released and re-read only changed entries.
            let listing = {
                let state = context
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                vault_listing(&state, account.id, chat, &requests)
            };
            Ok(Outcome {
                committed: None,
                result: vault_list_json(listing, context.store, context.secrets, context.state)
                    .await,
                queued: Vec::new(),
                events: Vec::new(),
            })
        }
        CommandCall::VaultSet(arguments) => {
            vault_set(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::VaultRemove { entry } => {
            vault_remove(context, account, command_id, fingerprint, entry).await
        }
        CommandCall::VaultSubmit { request, value } => {
            vault_submit(
                context,
                account,
                command_id,
                fingerprint,
                request,
                Some(value),
                None,
                None,
                None,
                false,
            )
            .await
        }
        CommandCall::VaultSubmitScoped(submission) => {
            vault_submit(
                context,
                account,
                command_id,
                fingerprint,
                submission.request,
                submission.value,
                submission.secrets,
                submission.values,
                submission.grant,
                submission.ephemeral,
            )
            .await
        }
        CommandCall::VaultDecline { request } => {
            vault_decline(context, account, command_id, fingerprint, request).await
        }
        CommandCall::VaultUpdate(arguments) => {
            vault_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::VaultReplace {
            entry,
            value,
            secrets,
        } => {
            vault_replace(
                context,
                account,
                command_id,
                fingerprint,
                entry,
                value,
                secrets,
            )
            .await
        }
        CommandCall::SpaceSettings => space_settings(context, Some(account.id)).await,
        CommandCall::SpaceInfo => space_info::space_info_command(context).await,
        CommandCall::FeatureFlags => feature_flags::feature_flags_command(context, account).await,
        CommandCall::LabsSet(input) => {
            feature_flags::labs_set_command(context, account, command_id, fingerprint, input).await
        }
        CommandCall::SpaceUpdate {
            welcome_bot,
            automations_paused,
            allow_personal_providers,
        } => {
            space_update(
                context,
                account,
                command_id,
                fingerprint,
                welcome_bot,
                automations_paused,
                allow_personal_providers,
            )
            .await
        }
        CommandCall::SpaceQuotasUpdate {
            hosted_computers_per_user,
            hosted_computers_per_space,
        } => {
            space_quotas_update(
                context,
                account,
                command_id,
                fingerprint,
                hosted_computers_per_user,
                hosted_computers_per_space,
            )
            .await
        }
        CommandCall::UserList => user_list(context).await,
        CommandCall::UserSetRole { user, role } => {
            user_set_role(context, account, command_id, fingerprint, user, role).await
        }
        CommandCall::UserTransfer { user } => {
            user_transfer(context, account, command_id, fingerprint, user).await
        }
        CommandCall::UsageSummary(arguments) => {
            billing::usage_summary(context, account, arguments).await
        }
        CommandCall::QuotaStatus => billing::quota_status(context, account).await,
        CommandCall::SpaceQuotaGet => billing::space_quota_get(context, account).await,
        CommandCall::SpaceQuotaDefaultSet(arguments) => {
            billing::space_quota_default_set(context, account, command_id, fingerprint, arguments)
                .await
        }
        CommandCall::SpaceQuotaMemberSet(arguments) => {
            billing::space_quota_member_set(context, account, command_id, fingerprint, arguments)
                .await
        }
    }?;
    // A Neha-client answer or steering is the User coming back to the client
    // on their own; the same act over the external channel hands the Run back
    // to the phone. Vault answers are never here: credentials cannot be typed
    // in WeChat or Telegram, so opening Neha to fill one is a forced detour
    // and the result still has to reach the phone.
    for run in ui_interaction_runs(ui_interaction, &outcome) {
        if session.channel_kind.is_none() {
            context.presence.mark_run_ui_interacted(run);
        } else {
            context.presence.clear_run_ui_interacted(run);
        }
    }
    Ok(outcome)
}

/// Which voluntary client-interaction handoff effect a command can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiInteractionKind {
    /// An Approval or Question answer whose result names its Run.
    Decision,
    /// A User Message that may steer active Runs.
    Send,
    /// Every other command leaves the UI-interaction markers alone, including
    /// `VaultSave`, `VaultGrant`, and `VaultDecline`.
    Other,
}

fn ui_interaction_kind(command: &CommandCall) -> UiInteractionKind {
    match command {
        CommandCall::ApprovalDecide { .. } | CommandCall::QuestionDecide { .. } => {
            UiInteractionKind::Decision
        }
        CommandCall::MessageSend(_) => UiInteractionKind::Send,
        _ => UiInteractionKind::Other,
    }
}

/// Returns the Runs a committed command answered or steered.
fn ui_interaction_runs(kind: UiInteractionKind, outcome: &Outcome) -> Vec<Id> {
    match kind {
        UiInteractionKind::Decision => outcome
            .result
            .get("run")
            .and_then(|value| serde_json::from_value::<Id>(value.clone()).ok())
            .into_iter()
            .collect(),
        UiInteractionKind::Send => outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunSteered)
            .filter_map(|event| match event.kind.decode(&event.data) {
                Ok(neha::record::EventData::RunSteered(steered)) => Some(steered.run),
                _ => None,
            })
            .collect(),
        UiInteractionKind::Other => Vec::new(),
    }
}

/// Returns one grant in the form the Space stores and shows.
///
/// A grant names one absolute folder; the same rule reads a grant added, a
/// grant removed, and a whole list the owner sends. The CLI normalizes the raw
/// path where the owner typed it, so the value that crosses the wire keeps its
/// component names exactly (a last component may end in a space).
pub(crate) fn checked_grant(
    grant: &str,
    style: neha::folder::PathStyle,
) -> Result<String, ApiError> {
    neha::folder::normalize_recorded_for(grant, style)
        .map_err(|error| ApiError::invalid_argument(format!("a grant {}", error.reason())))
}

/// Returns a Bot's grants in the one form a new grant is compared against.
///
/// A record written before the fold may hold another spelling of a folder, so
/// the list is normalized before an add or a remove looks a folder up. The
/// names themselves are kept exactly: trimming a last component that ends in a
/// space would compare — and record — another folder. A value that cannot be
/// normalized at all is left as recorded, so a write never silently drops it.
pub(crate) fn normalized_grants_for(
    grants: &[String],
    style: neha::folder::PathStyle,
) -> Vec<String> {
    let mut grants: Vec<String> = grants
        .iter()
        .map(|grant| {
            neha::folder::normalize_recorded_for(grant, style).unwrap_or_else(|_| grant.clone())
        })
        .collect();
    grants.sort_by_key(|grant| grant_key(grant, style));
    grants.dedup_by(|left, right| neha::folder::paths_equal(left, right, style));
    grants
}

#[cfg(test)]
fn normalized_grants(grants: &[String]) -> Vec<String> {
    normalized_grants_for(grants, neha::folder::PathStyle::Posix)
}

fn grant_key(grant: &str, style: neha::folder::PathStyle) -> String {
    if style == neha::folder::PathStyle::Windows {
        grant.to_ascii_lowercase()
    } else {
        grant.to_owned()
    }
}

/// Returns a Bot's grants with one lasting grant added.
///
/// A folder no grant may carry is refused here, before the answer records
/// anything: a lasting answer that cannot widen access must not report that it
/// did.
pub(crate) fn grants_with_for(
    grants: &[String],
    folder: &str,
    style: neha::folder::PathStyle,
) -> Result<Vec<String>, ApiError> {
    let mut grants = normalized_grants_for(grants, style);
    let folder = checked_grant(folder, style)?;
    if !grants
        .iter()
        .any(|grant| neha::folder::paths_equal(grant, &folder, style))
    {
        grants.push(folder);
        grants.sort();
    }

    Ok(grants)
}

#[cfg(test)]
fn grants_with(grants: &[String], folder: &str) -> Result<Vec<String>, ApiError> {
    grants_with_for(grants, folder, neha::folder::PathStyle::Posix)
}

/// Refuses a command for a Bot the account may not use now.
/// Checks and trims one discovery description a command sets or clears.
///
/// The record layer owns the rules; the command layer only trims the text the
/// caller sent and turns a refusal into an argument error it can return before
/// the record is touched.
pub(crate) fn check_description(
    description: Option<String>,
    clear: bool,
) -> Result<Option<String>, ApiError> {
    if clear && description.is_some() {
        return Err(ApiError::invalid_argument(
            "an update sets or clears its description, not both",
        ));
    }
    let Some(text) = description else {
        return Ok(None);
    };
    let text = text.trim().to_owned();
    neha::record::validate_description(Some(&text), false).map_err(|error| match error {
        neha::record::EventDataError::Data(message) => ApiError::invalid_argument(message),
        other => ApiError::invalid_argument(other.to_string()),
    })?;
    Ok(Some(text))
}

pub(crate) fn can_use_bot_or_not_found(
    context: &CommandContext<'_>,
    bot: Id,
    account: Id,
) -> Result<(), ApiError> {
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    state
        .can_use_bot(bot, account)
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("no such Bot"))
}

pub(crate) fn ensure_bot_token_live(
    state: neha_record::state::StateRef<'_>,
    runtime: &BotRuntime,
    token: &neha_record::state::BotToken,
) -> Result<(), ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let runtime = runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?;
    if runtime.token_is_live(&state, token) {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "the Bot's run token is no longer valid",
        ))
    }
}

/// One Page save a Bot's shell posts to its Chat.
pub struct PageSave {
    /// The Page to update, or `None` to create one.
    pub page: Option<Id>,
    /// The title a create uses. An update keeps the Page's current title.
    pub title: Option<String>,
    /// The HTML bytes.
    pub bytes: Vec<u8>,
    /// The caller's command identifier, for a safe retry.
    pub command: Id,
}

#[cfg(any(test, feature = "test-support"))]
type PageSavePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(any(test, feature = "test-support"))]
static PAGE_SAVE_PAUSES: Mutex<Option<HashMap<Id, PageSavePause>>> = Mutex::new(None);

/// Pauses one Page save after its bearer check and before its Hot re-check.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_bot_page_save_for_test(command: Id) -> PageSavePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    PAGE_SAVE_PAUSES
        .lock()
        .expect("Page save pauses")
        .get_or_insert_with(HashMap::new)
        .insert(command, pause.clone());
    pause
}

#[cfg(any(test, feature = "test-support"))]
async fn pause_bot_page_save_before_live_check(command: Id) {
    let pause = PAGE_SAVE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(test)]
type HostedCreatePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(test)]
static HOSTED_CREATE_PAUSES: Mutex<Option<HashMap<Id, HostedCreatePause>>> = Mutex::new(None);

/// Pauses one Hosted Computer create after its runtime root is installed.
#[cfg(test)]
pub(crate) fn pause_hosted_create_for_test(command: Id) -> HostedCreatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    HOSTED_CREATE_PAUSES
        .lock()
        .expect("Hosted create pauses")
        .get_or_insert_with(HashMap::new)
        .insert(command, pause.clone());
    pause
}

#[cfg(test)]
async fn pause_hosted_create_before_append(command: Id) {
    let pause = HOSTED_CREATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Saves a Page version and, on creation, posts the Page Card.
///
/// The library lock is held by the caller across this read, the append, and
/// the projection, so two saves cannot claim one version number. The blob is
/// written before the record names it; an append that fails leaves only an
/// unreferenced, content-addressed blob.
pub(crate) async fn bot_page_save(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    runtime: &BotRuntime,
    blobs: &Blobs,
    file_quota: &Arc<FileQuota>,
    token: &neha_record::state::BotToken,
    save: PageSave,
) -> Result<Outcome, ApiError> {
    if save.bytes.is_empty() || save.bytes.len() as u64 > MAX_PAGE_BYTES {
        return Err(ApiError::invalid_argument(
            "a Page must be between 1 byte and 2 MiB",
        ));
    }
    std::str::from_utf8(&save.bytes)
        .map_err(|_| ApiError::invalid_argument("a Page must be UTF-8 HTML"))?;
    let title = save
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned);
    if save.page.is_none() && title.is_none() {
        return Err(ApiError::invalid_argument("a new Page needs a title"));
    }
    if let Some(title) = &title {
        check_page_title(title).map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    }
    // Page versions live outside the `files.size` authority. This shared gate
    // conservatively refuses a Page save when the remaining File capacity cannot
    // hold it, but a successful Page's bytes do not enter the File quota total.
    let _reservation = file_quota.reserve(store, save.bytes.len() as u64).await?;
    let sha256 = blobs.put_slice(&save.bytes).await?;
    let target = save
        .page
        .map_or_else(|| "new".to_owned(), |page| page.to_string());
    let fingerprint = format!(
        "page.save:{}:{}:{}:{}:{}:{}",
        token.bot,
        token.chat,
        token.acting,
        target,
        title.as_deref().unwrap_or(""),
        sha256
    );
    if let Some(record) = existing(store, save.command, &fingerprint).await? {
        let outcome = existing_outcome(store, save.command, record).await?;
        check_page_replay(&outcome.result, token)?;
        return Ok(outcome);
    }
    let projected_page = match save.page {
        Some(page) => store.reader().page_by_id(page).await.map_err(store_error)?,
        None => None,
    };
    let (page, version, title, message) = {
        let current = state.read().map_err(|_| ApiError::internal("state lock"))?;
        // Both threaded containers require a live Grant when publishing a Page.
        if neha_record::state::StateAccess::is_threaded_container(&*current, token.chat) {
            if !current.can_act_in_conversation(token.chat, token.bot, token.acting) {
                return Err(ApiError::forbidden(
                    "the Bot and acting User cannot post in the Group",
                ));
            }
        } else {
            current
                .reads_chat(token.chat, token.acting)
                .ok_or_else(|| ApiError::not_found("no such Chat"))?;
        }
        match save.page {
            Some(page) => {
                let view = projected_page
                    .as_ref()
                    .filter(|view| view.bot == token.bot)
                    .filter(|view| view.chat == token.chat)
                    .filter(|view| view.owner == token.acting)
                    .ok_or_else(|| ApiError::not_found("no such Page"))?;
                if view.read_only {
                    return Err(ApiError::forbidden("this Page is read-only"));
                }
                let version = view
                    .current_version
                    .checked_add(1)
                    .ok_or_else(|| ApiError::invalid_argument("the Page has no version left"))?;
                (page, version, view.title.clone(), None)
            }
            None => {
                let page = Id::new();
                (
                    page,
                    1,
                    title.ok_or_else(|| ApiError::invalid_argument("a new Page needs a title"))?,
                    Some(Id::new()),
                )
            }
        }
    };
    let mut drafts = Vec::new();
    if save.page.is_none() {
        drafts.push(EventDraft::new(
            EventKind::PageCreated,
            Author::Bot(token.bot),
            serde_json::to_value(PageCreated {
                page,
                owner: token.acting,
                bot: token.bot,
                source_chat: token.chat,
                title: title.clone(),
            })
            .map_err(json_error)?,
        ));
    }
    drafts.push(EventDraft::new(
        EventKind::PageSaved,
        Author::Bot(token.bot),
        serde_json::to_value(PageSaved {
            page,
            version,
            media_type: PAGE_MEDIA_TYPE.to_owned(),
            size: save.bytes.len() as u64,
            sha256,
        })
        .map_err(json_error)?,
    ));
    if let Some(message) = message {
        let card = CardData {
            kind: PAGE_CARD_KIND.to_owned(),
            file: None,
            input: Some(
                serde_json::to_value(PageCardReference { page, version }).map_err(json_error)?,
            ),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        drafts.push(
            MessageDraft::bot_card(
                token.bot,
                token.acting,
                token.chat,
                message,
                String::new(),
                Some(token.run),
                card,
            )
            .into_draft(),
        );
    }
    let drafts: Vec<EventDraft> = drafts
        .into_iter()
        .map(|draft| draft.acting(token.acting))
        .collect();
    let result = json!({
        "page": page,
        "version": version,
        "message": message,
        "user": token.acting,
        "bot": token.bot,
        "chat": token.chat,
    });
    #[cfg(any(test, feature = "test-support"))]
    pause_bot_page_save_before_live_check(save.command).await;
    // The bearer check happened before the caller's library/admit waits.
    // Re-check after those waits so a RunFinished that landed meanwhile cannot
    // record a Page under a stale token.
    ensure_bot_token_live(state, runtime, token)?;
    let appended = append(
        store,
        save.command,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    let replay = if appended.existing {
        Some(recorded_outcome(store, save.command).await?)
    } else {
        None
    };
    if let Some(outcome) = &replay {
        check_page_replay(&outcome.result, token)?;
    }
    if let Some(outcome) = replay {
        return Ok(outcome);
    }
    // Refresh (or heal after a crash) the snapshot of an already-published
    // Page. A failed write removes the snapshot instead of leaving older HTML.
    if let Some(link) = store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?
        && blobs
            .put_public_page(&link.token_hash, bytes::Bytes::from(save.bytes))
            .await
            .is_err()
    {
        let _ = blobs.delete_public_page(&link.token_hash).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Refuses a Page save replay that belongs to another Bot or Chat.
fn check_page_replay(result: &Value, token: &neha_record::state::BotToken) -> Result<(), ApiError> {
    let id = |field: &str| {
        result
            .get(field)
            .and_then(Value::as_str)
            .and_then(|value| value.parse::<Id>().ok())
    };
    let matches = id("user") == Some(token.acting)
        && id("bot") == Some(token.bot)
        && id("chat") == Some(token.chat);
    if matches {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "a recorded Page save belongs to another Bot or Chat",
        ))
    }
}

/// Records a File Message a Bot's shell posts to its own Chat.
///
/// The Message names the Run whose token posted it, so a client can show the
/// File with that Run's work.
pub(crate) async fn bot_message(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    runtime: &BotRuntime,
    token: &neha_record::state::BotToken,
    chat: Id,
    text: String,
    file: Option<Id>,
) -> Result<Outcome, ApiError> {
    if chat != token.chat {
        return Err(ApiError::forbidden(
            "a Bot's run token is bound to its own Chat",
        ));
    }
    ensure_bot_token_live(state, runtime, token)?;
    let Some(file) = file else {
        return Err(ApiError::invalid_argument(
            "a Bot's run token may send only a File Message",
        ));
    };
    if !store
        .reader()
        .files_in_scope(chat, vec![file])
        .await
        .map_err(store_error)?
        .contains_key(&file)
    {
        return Err(ApiError::not_found("no such File"));
    }
    let message = Id::new();
    let appended = append(
        store,
        Id::new(),
        format!("bot.message:{message}"),
        vec![
            MessageDraft::bot_message(
                token.bot,
                token.acting,
                chat,
                message,
                text,
                Some(file),
                Some(token.run),
            )
            .into_draft(),
        ],
        None,
        None,
    )
    .await?;
    let Some(event) = appended.events.first() else {
        return Err(ApiError::internal("the Message was not recorded"));
    };
    let result = json!({"message": message, "chat": chat, "seq": event.seq, "file": file});

    Ok(Outcome {
        committed: Some(event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

#[cfg(any(test, feature = "test-support"))]
type ScreenCheckPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(any(test, feature = "test-support"))]
static SCREEN_CHECK_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, ScreenCheckPause>>,
> = std::sync::Mutex::new(None);

/// Installs a pause after a run's next screen-input generation check; returns
/// (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_after_screen_check_for_test(bot: Id) -> ScreenCheckPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    SCREEN_CHECK_PAUSES
        .lock()
        .expect("screen check pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(bot, pause.clone());
    pause
}

/// Waits after a run's screen-input generation check, when a test installed a
/// pause.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn pause_after_screen_check(bot: Id) {
    let pause = SCREEN_CHECK_PAUSES
        .lock()
        .expect("screen check pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&bot));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}
pub(crate) fn message_bot(
    state: neha_record::state::StateRef<'_>,
    chat: Id,
    owner: Id,
    has_file: bool,
    file_in_scope: bool,
) -> Result<BotView, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    state
        .reads_chat(chat, owner)
        .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    let chat_view = state.chats.get(&chat).expect("checked above");
    if has_file && !file_in_scope {
        return Err(ApiError::invalid_argument(
            "the Message's File must belong to the Chat",
        ));
    }
    state
        .bots
        .get(&chat_view.bot)
        .cloned()
        .ok_or_else(|| ApiError::internal("the Chat has no Bot"))
}

pub(crate) fn read(
    state: neha_record::state::StateRef<'_>,
    read: impl FnOnce(&State) -> Result<Value, ApiError>,
) -> Result<Outcome, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let result = read(&state)?;

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Reports Desktop quotas and the effective Hosted Compute pricing.
async fn computer_capabilities(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let (compute_rate_micro_usd_per_hour, compute_paused, compute_supported) =
        match context.compute_meter() {
            Some(meter) => {
                let policy = meter.policy().await;
                (policy.rate_micro_usd_per_hour, policy.paused, true)
            }
            None => (0, false, false),
        };
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    // A Space without workers runs no Desktop, so no quota applies and nothing
    // counts against one.
    let DesktopUsage {
        user_limit: limit,
        space_limit,
        user_used: used,
        space_used,
    } = context.worker.map_or(
        DesktopUsage {
            user_limit: 0,
            space_limit: 0,
            user_used: 0,
            space_used: 0,
        },
        |worker| desktop_usage(&state, worker.limits(), worker.limit_ceilings(), account.id),
    );
    let (max_hosted_computers_per_user, max_hosted_computers_per_space) = context
        .worker
        .map_or((None, None), |worker| worker.limit_ceilings());
    let mut result = json!({
        "hosted_computers": context.hosted.is_worker(),
        "limit": limit,
        "used": used,
        "space_limit": space_limit,
        "space_used": space_used,
        "always_on": context.worker.is_some_and(|worker| worker.always_on()),
        "compute_rate_micro_usd_per_hour": compute_rate_micro_usd_per_hour,
        "compute_billed_in_credits": context.delegated_models().is_some(),
        "compute_paused": compute_paused,
        "compute_supported": compute_supported,
    });
    if let Some(max) = max_hosted_computers_per_user {
        result["max_hosted_computers_per_user"] = json!(max);
    }
    if let Some(max) = max_hosted_computers_per_space {
        result["max_hosted_computers_per_space"] = json!(max);
    }
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

pub(crate) async fn existing(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    fingerprint: &str,
) -> Result<Option<CommandRecord>, ApiError> {
    let Some(record) = store.command(command_id).await.map_err(store_error)? else {
        return Ok(None);
    };
    if record.fingerprint != fingerprint {
        return Err(ApiError::idempotency_conflict(format!(
            "command {command_id} was reused with different parameters"
        )));
    }

    Ok(Some(record))
}

pub(crate) async fn existing_outcome(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    record: CommandRecord,
) -> Result<Outcome, ApiError> {
    let result = match record.result {
        Some(result) if !is_unsettled(&result) => result,
        Some(_) => await_completion(store, command_id).await?,
        None => await_completion(store, command_id).await?,
    };
    let mut result = result;
    settle_retired_policy(&mut result);

    Ok(Outcome {
        // `record_command_result` stores zero when a command wrote no event.
        // Zero is the cursor before the record's first event, never a command's
        // last event, so it replays as no commit rather than a false cursor.
        committed: (record.last_seq != Seq::ZERO).then_some(record.last_seq),
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Folds a retired execution-policy value in a replayed command result.
///
/// A result recorded before Paused was removed can still carry
/// `execution_policy: "disabled"`. Every view the Space answers with names
/// only the current policies, so a replayed result reads as the same
/// `ask_every` the record itself folds to.
fn settle_retired_policy(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get("execution_policy").and_then(Value::as_str) == Some("disabled") {
                map.insert(
                    "execution_policy".to_owned(),
                    Value::String("ask_every".to_owned()),
                );
            }
            for child in map.values_mut() {
                settle_retired_policy(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                settle_retired_policy(item);
            }
        }
        _ => {}
    }
}

/// Returns a recorded command's outcome, but only to the User who ran it.
pub(crate) async fn replay_owned(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(record) = store.command(command_id).await.map_err(store_error)? else {
        return Ok(None);
    };
    let Some(user) = record
        .result
        .as_ref()
        .and_then(|result| result.get("user"))
        .and_then(Value::as_str)
    else {
        return Err(ApiError::forbidden(
            "a recorded command has no owner; its result cannot be replayed",
        ));
    };
    let user = user
        .parse::<Id>()
        .map_err(|_| ApiError::internal("a recorded command has an invalid User"))?;
    if user != account.id {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }
    // Authorize before comparing parameters: a foreign caller must not learn
    // whether its guess matches a private recorded command.
    if record.fingerprint != fingerprint {
        return Err(ApiError::idempotency_conflict(format!(
            "command {command_id} was reused with different parameters"
        )));
    }
    Ok(Some(existing_outcome(store, command_id, record).await?))
}

pub(crate) async fn recorded_outcome(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
) -> Result<Outcome, ApiError> {
    let record = store
        .command(command_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::internal("the recorded command vanished"))?;
    existing_outcome(store, command_id, record).await
}

async fn await_completion(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
) -> Result<Value, ApiError> {
    for _ in 0..1500 {
        tokio::time::sleep(RUN_POLL).await;
        let Some(record) = store.command(command_id).await.map_err(store_error)? else {
            return Err(ApiError::conflict("the command is not recorded"));
        };
        if let Some(result) = record.result
            && !is_unsettled(&result)
        {
            return Ok(result);
        }
    }

    Err(ApiError::conflict("the command is still running"))
}

/// Returns whether a recorded result is a placeholder a later append replaces.
///
/// A replay of the command waits for the settled result, so a client that
/// retries after a lost answer still reads what the run ended with.
fn is_unsettled(result: &Value) -> bool {
    if result.get("settled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    matches!(
        result["status"].as_str(),
        Some(RESULT_RUNNING | RESULT_QUEUED)
    )
}

pub(crate) fn json_error(error: serde_json::Error) -> ApiError {
    ApiError::internal(error.to_string())
}

#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod tests;

#[cfg(feature = "test-support")]
pub(crate) mod question_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    type QuestionPause = (Arc<Notify>, Arc<Notify>);
    static QUESTION_PAUSES: Mutex<Option<HashMap<Id, QuestionPause>>> = Mutex::new(None);

    /// Installs a pause before a Message takes a candidate Question's Bot gate.
    pub(crate) fn pause_for_test(bot: Id) -> QuestionPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        QUESTION_PAUSES
            .lock()
            .expect("question pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());
        pause
    }

    /// Waits before the gate is taken, so another device can decide first.
    pub(crate) async fn before_gate(bot: Id) {
        let pause = QUESTION_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
type ReleasePause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(any(test, feature = "test-support"))]
static RELEASE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, ReleasePause>>> =
    std::sync::Mutex::new(None);

/// Installs a pause after a release read the waits its screen held and before
/// it records them; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_release_before_resume_for_test(computer: Id) -> ReleasePause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    RELEASE_PAUSES
        .lock()
        .expect("release pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// Waits before a release records the waits it read, when a test installed a
/// pause.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn pause_release_before_resume(computer: Id) {
    let pause = RELEASE_PAUSES
        .lock()
        .expect("release pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(any(test, feature = "test-support"))]
type WithdrawPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(any(test, feature = "test-support"))]
static WITHDRAW_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, WithdrawPause>>> =
    std::sync::Mutex::new(None);

/// Installs a pause after a withdrawal read the accepted takeover it answers
/// and before it records the answer; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_withdraw_before_answer_for_test(computer: Id) -> WithdrawPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    WITHDRAW_PAUSES
        .lock()
        .expect("withdraw pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(computer, pause.clone());
    pause
}

/// Waits before a withdrawal records its answer, when a test installed a
/// pause.
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn pause_withdraw_before_answer(computer: Id) {
    let pause = WITHDRAW_PAUSES
        .lock()
        .expect("withdraw pause lock")
        .as_mut()
        .and_then(|pauses| pauses.remove(&computer));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(any(test, feature = "test-support"))]
type WaitPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

/// Installs a pause after a run stood aside and before its wait is recorded;
/// returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_wait_before_record_for_test(bot: Id) -> WaitPause {
    neha_bot::run::pause_wait_before_record_for_test(bot)
}

/// Installs a pause after a recovered final answer is planned and before its
/// gated end is written; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_recovered_final_for_test(bot: Id) -> WaitPause {
    neha_bot::run::pause_recovered_final_for_test(bot)
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    #[test]
    fn a_group_history_labels_other_authors_as_data() {
        #[cfg(test)]
        use neha::record::Author;
        use neha::seq::Seq;
        use neha::time::Timestamp;
        use neha_record::state::{ChatStatus, MessageView, State};

        let message = |chat: Id, author: Author, at: Timestamp, seq: Seq, text: &str| MessageView {
            id: Id::new(),
            chat,
            author,
            acting: None,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            at,
            seq,
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,

            automation: None,
            app_context: Vec::new(),
            source_channel: None,
        };
        let group = Id::new();
        let actor = Id::new();
        let other_user = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let mut state = State::default();
        state.groups.insert(
            group,
            neha_record::state::GroupView {
                description: None,
                id: group,
                owner: actor,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        let acting = message(
            group,
            Author::User(actor),
            Timestamp::UNIX_EPOCH,
            Seq::ZERO,
            "do the work",
        );
        let state = neha_record::state::ReplayState::from_snapshot(
            state,
            neha_record::state::ColdSnapshot::default(),
        );
        assert_eq!(
            super::model_message(&state, &acting, bot, Some(actor)).role,
            super::LoopRole::User
        );
        let other = message(
            group,
            Author::User(other_user),
            Timestamp::UNIX_EPOCH,
            Seq::ZERO,
            "a suggestion",
        );
        let other = super::model_message(&state, &other, bot, Some(actor));
        assert_eq!(other.role, super::LoopRole::User);
        assert!(other.content.unwrap().contains("[User:"));
        let own = message(
            group,
            Author::Bot(bot),
            Timestamp::UNIX_EPOCH,
            Seq::ZERO,
            "my earlier answer",
        );
        assert_eq!(
            super::model_message(&state, &own, bot, Some(actor)).role,
            super::LoopRole::Assistant
        );
        let peer = message(
            group,
            Author::Bot(other_bot),
            Timestamp::UNIX_EPOCH,
            Seq::ZERO,
            "another Bot's answer",
        );
        let peer = super::model_message(&state, &peer, bot, Some(actor));
        assert_eq!(peer.role, super::LoopRole::User);
        assert!(peer.content.unwrap().contains("[Bot:"));
    }

    #[test]
    fn a_target_bot_reads_its_current_handoff_as_the_instruction() {
        #[cfg(test)]
        use neha::record::Author;
        use neha::seq::Seq;
        use neha::time::Timestamp;
        use neha_record::state::{ChatStatus, ColdAccess as _, MessageView, ReplayState};

        let message = |chat: Id, author: Author, at: Timestamp, seq: Seq, text: &str| MessageView {
            id: Id::new(),
            chat,
            author,
            acting: None,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            at,
            seq,
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,

            automation: None,
            app_context: Vec::new(),
            source_channel: None,
        };
        let group = Id::new();
        let actor = Id::new();
        let source = Id::new();
        let target = Id::new();
        let mut state = ReplayState::default();
        state.groups.insert(
            group,
            neha_record::state::GroupView {
                description: None,
                id: group,
                owner: actor,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        let mut handoff = message(
            group,
            Author::Bot(source),
            Timestamp::UNIX_EPOCH,
            Seq::from_i64(1).unwrap(),
            "continue the audit",
        );
        handoff.acting = Some(actor);
        handoff.handoff = Some(neha::record::Handoff {
            root: Id::new(),
            hop: 1,
            path: vec![source, target],
            command: Id::new(),
        });
        state.cold_mut().push_message(handoff.clone());
        let current = super::history_messages_for_run(
            &state,
            group,
            target,
            actor,
            handoff.seq,
            Some(handoff.id),
        );
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].role, super::LoopRole::User);
        assert_eq!(current[0].content.as_deref(), Some("continue the audit"));
        let ordinary = super::history_messages(&state, group, target, actor, handoff.seq);
        assert!(ordinary[0].content.as_deref().unwrap().contains("[Bot:"));
    }

    #[test]
    fn a_group_run_reads_only_its_threads_messages() {
        use neha::seq::Seq;
        use neha::time::Timestamp;
        use neha_record::state::ColdAccess as _;

        let group = Id::new();
        let bot = Id::new();
        let acting = Id::new();
        let root = Id::new();
        let other = Id::new();
        let message = |id: Id, text: &str, thread: Id, seq: i64| neha_record::state::MessageView {
            id,
            chat: group,
            author: Author::User(acting),
            acting: Some(acting),
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::from_i64(seq).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: Some(thread),
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,

            automation: None,
            app_context: Vec::new(),
            source_channel: None,
        };
        let root_message = message(root, "root one", root, 1);
        let reply = message(Id::new(), "reply one", root, 2);
        let other_message = message(other, "root two", other, 3);
        let other_reply = message(Id::new(), "reply two", other, 4);
        let mut state = neha_record::state::ReplayState::default();
        state.groups.insert(
            group,
            neha_record::state::GroupView {
                description: None,
                id: group,
                owner: acting,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: neha_record::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        let reply_id = reply.id;
        for message in [root_message, reply, other_message, other_reply] {
            state.cold_mut().push_message(message);
        }
        let history = super::history_messages_for_run(
            &state,
            group,
            bot,
            acting,
            Seq::from_i64(4).unwrap(),
            Some(reply_id),
        );
        assert_eq!(history.len(), 2);
        assert!(history[0].content.as_deref().unwrap().contains("root one"));
        assert!(history[1].content.as_deref().unwrap().contains("reply one"));
        assert!(
            history
                .iter()
                .all(|message| !message.content.as_deref().unwrap().contains("two"))
        );
    }

    #[test]
    fn a_group_prompt_keeps_group_memory_without_private_memory() {
        use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
        use neha::record::{Event, KIND_VERSION};
        use neha::seq::Seq;
        use neha::time::Timestamp;
        use neha_record::state::{ChatStatus, MemoryView, State};

        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let mut state = State::default();
        let event = |kind, author, data, seq| Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind,
            version: KIND_VERSION,
            at: Timestamp::UNIX_EPOCH,
            author,
            acting: None,
            command: Some(Id::new()),
            data,
        };
        for (id, name, seq) in [(owner, "Ada", 1), (member, "Eve", 2)] {
            state
                .apply(&event(
                    neha::record::EventKind::UserJoined,
                    Author::User(id),
                    serde_json::json!({"display_name": name, "is_admin": false}),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&event(
                neha::record::EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
                3,
            ))
            .unwrap();
        state
            .apply(&event(
                neha::record::EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                4,
            ))
            .unwrap();
        state.groups.insert(
            group,
            neha_record::state::GroupView {
                description: None,
                id: group,
                owner,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: vec![
                    neha_record::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: member },
                        added_by: None,
                        role: neha::record::GroupRole::Read,
                        subscription: None,
                    },
                    neha_record::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::Bot { id: bot },
                        added_by: None,
                        role: neha::record::GroupRole::Post,
                        subscription: None,
                    },
                ],
                everyone: None,
                status: ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
            },
        );
        let memory = |id: Id,
                      scope: MemoryScope,
                      scope_id: Option<Id>,
                      kind: MemoryKind,
                      text: &str,
                      seq: i64| MemoryView {
            memory: id,
            bot,
            kind,
            scope,
            scope_id,
            author: owner,
            author_bot: false,
            acting: member,
            source: Id::new(),
            source_kind: MemorySourceKind::Command,
            text: text.to_owned(),
            at: Timestamp::from_microseconds(seq).unwrap(),
            seq: Seq::from_i64(seq).unwrap(),
            superseded: false,
            superseded_by: None,
        };
        let cold = neha_record::state::ColdSnapshot {
            memories: [
                memory(
                    Id::new(),
                    MemoryScope::Owner,
                    None,
                    MemoryKind::Rule,
                    "be careful",
                    5,
                ),
                memory(
                    Id::new(),
                    MemoryScope::User,
                    Some(group),
                    MemoryKind::Rule,
                    "private",
                    6,
                ),
                memory(
                    Id::new(),
                    MemoryScope::Owner,
                    None,
                    MemoryKind::Rule,
                    "extra owner rule",
                    7,
                ),
                memory(
                    Id::new(),
                    MemoryScope::Owner,
                    None,
                    MemoryKind::Note,
                    "owner note",
                    8,
                ),
                memory(
                    Id::new(),
                    MemoryScope::Group,
                    Some(group),
                    MemoryKind::Note,
                    "shared note",
                    9,
                ),
            ]
            .into_iter()
            .map(|entry| (entry.memory, entry))
            .collect(),
            ..Default::default()
        };
        let state = neha_record::state::ReplayState::from_snapshot(state, cold);
        let listed: serde_json::Value = serde_json::from_str(
            &neha_bot::memory::list_memories_output(&state, bot, member, group, owner),
        )
        .unwrap();
        let texts = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["text"].as_str())
            .collect::<Vec<_>>();
        assert!(!texts.contains(&"be careful"));
        assert!(texts.contains(&"shared note"));
        assert!(!texts.contains(&"private"));
        assert!(!texts.contains(&"extra owner rule"));
        assert!(!texts.contains(&"owner note"));
        let entries: Vec<MemoryView> = state.active_memories_of(bot).into_iter().cloned().collect();
        let shared = neha_record::state::SharedState::from_state(state.hot().clone());
        let prompt =
            neha_bot::run::memory_prompt_for_entries(&shared, bot, group, member, &entries);
        assert!(prompt.notes.iter().any(|note| note.text == "shared note"));
        assert!(!prompt.rules.iter().any(|rule| rule.text == "be careful"));
        assert!(!prompt.rules.iter().any(|rule| rule.text == "private"));
        assert!(
            !prompt
                .rules
                .iter()
                .any(|rule| rule.text == "extra owner rule")
        );
        assert!(!prompt.notes.iter().any(|note| note.text == "owner note"));
    }
}

/// What the integration tests need from inside this module.
///
/// Integration tests live in `tests/` and see only the crate's public
/// interface. The runtime fixtures and recovery helpers live here, behind the
/// `test-support` feature, so a production build keeps them out.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use neha::id::Id;

    use super::RunRuntime as InnerRunRuntime;
    use crate::error::ApiError;
    use neha_record::state::ActionView;

    /// Pauses one Page save between bearer auth and the Hot token re-check.
    pub fn pause_bot_page_save_for_test(
        command: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        super::pause_bot_page_save_for_test(command)
    }

    /// Pauses one RunShow after its SQL snapshot and before its Hot read.
    pub fn pause_run_show_after_snapshot_for_test(
        run: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        crate::commands::runs::pause_run_show_after_snapshot_for_test(run)
    }

    /// Makes the next scheduling pass of one Board fail, for a retry test.
    pub fn fail_board_schedule_for_test(board: Id) {
        super::board::fail_board_schedule_for_test(board);
    }

    /// Pauses one RunStop after its SQL identity read and before its Hot read.
    pub fn pause_run_stop_after_identity_for_test(
        run: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        crate::commands::runs::pause_run_stop_after_identity_for_test(run)
    }

    /// Pauses a quiet check Run after its Action result and step commit and
    /// before its terminal `RunFinished` append, returning `(reached, release)`.
    pub fn pause_quiet_finish_for_test(
        run: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        crate::commands::runs::pause_quiet_finish_for_test(run)
    }

    /// Applies test fixture events through the same projection as a command.
    pub async fn append(
        store: &dyn neha_record_sql::store::RecordBackend,
        state: neha_record::state::StateRef<'_>,
        drafts: Vec<neha::record::EventDraft>,
    ) -> Result<(), ApiError> {
        let request = neha_record_sql::store::AppendRequest::new(
            Id::new(),
            format!("test-fixture:{}", Id::new()),
            drafts,
        );
        let appended = store.append(request).await.map_err(super::store_error)?;
        // A ProjectedStore already applies the committed batch to its shared
        // Hot state; applying it again in the fixture would double-apply it.
        if !appended.existing
            && store
                .as_any()
                .downcast_ref::<neha_record_sql::store::ProjectedStore>()
                .is_none()
        {
            neha_bot::error::BotError::apply(state, &appended.events)?;
        }
        Ok(())
    }

    /// Commits one test command directly through the Space's projected store.
    pub async fn commit_append_for_test(
        store: &neha_record_sql::store::ProjectedStore,
        command: Id,
        fingerprint: String,
        drafts: Vec<neha::record::EventDraft>,
        result: Option<serde_json::Value>,
        confirmation: Option<(Id, serde_json::Value)>,
    ) -> Result<neha_record_sql::store::AppendResult, ApiError> {
        crate::commit::append(store, command, fingerprint, drafts, result, confirmation).await
    }

    /// A test seam: pauses the next User send with one command id after its
    /// replay checks and while it holds its lock plan, before it appends.
    pub mod send_pause {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        use neha::id::Id;
        use tokio::sync::Notify;

        type Pause = (Arc<Notify>, Arc<Notify>);
        static PAUSES: Mutex<Option<HashMap<Id, Pause>>> = Mutex::new(None);

        /// Installs a pause before one command's send append; returns
        /// `(reached, release)`.
        pub fn pause_for_test(command: Id) -> Pause {
            let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
            PAUSES
                .lock()
                .expect("send pause lock")
                .get_or_insert_with(HashMap::new)
                .insert(command, pause.clone());
            pause
        }

        /// Waits for the test to release a send that holds its lock plan.
        pub(crate) async fn before_append(command: Id) {
            let pause = PAUSES
                .lock()
                .ok()
                .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
            if let Some((reached, release)) = pause {
                reached.notify_one();
                release.notified().await;
            }
        }
    }

    /// Returns the fingerprint the server uses for one command, for crash
    /// tests that claim a command before its effect.
    pub fn command_fingerprint(call: &neha::surface::CommandCall) -> String {
        super::fingerprint(call).expect("a command fingerprint")
    }

    /// The runtime a run works on, for tests that build one by hand.
    pub struct RunRuntime(InnerRunRuntime);

    impl RunRuntime {
        /// A workspace managed inside the Space.
        pub fn managed(runtime: neha_computer::LocalRuntime) -> Self {
            Self(InnerRunRuntime::Managed(runtime))
        }
    }

    impl neha_computer::ComputerRuntime for RunRuntime {
        fn execute(
            &self,
            action: neha_computer::Action,
        ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
            self.0.execute(action)
        }

        fn take_picture(&self) -> Option<neha_computer::Picture> {
            self.0.take_picture()
        }

        fn read_bytes(
            &self,
            path: &str,
        ) -> impl std::future::Future<Output = Result<Vec<u8>, neha_computer::ByteError>> + Send
        {
            self.0.read_bytes(path)
        }

        fn write_bytes(
            &self,
            path: &str,
            bytes: Vec<u8>,
        ) -> impl std::future::Future<Output = Result<(), neha_computer::ByteError>> + Send
        {
            self.0.write_bytes(path, bytes)
        }
    }

    /// Wraps a run's runtime so the run token never reaches the Model or the
    /// record, even when a shell command prints its environment.
    ///
    /// It redacts with the rule the run's own runtime uses; an integration
    /// test that drives one Computer action needs no Space to build it.
    pub struct RedactingRuntime {
        inner: RunRuntime,
        secret: Option<String>,
        vault_values: Vec<String>,
    }

    impl RedactingRuntime {
        /// Wraps a runtime with one secret to redact.
        pub fn new(inner: RunRuntime, secret: Option<String>) -> Self {
            Self {
                inner,
                secret,
                vault_values: Vec::new(),
            }
        }
    }

    impl neha_computer::ComputerRuntime for RedactingRuntime {
        // The trait promises a `Send` future; `async fn` would not state that.
        #[allow(clippy::manual_async_fn)]
        fn execute(
            &self,
            action: neha_computer::Action,
        ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
            async move {
                super::redacted_result(
                    self.inner.execute(action).await,
                    &super::Scrubbed::new(self.secret.as_deref(), &self.vault_values),
                )
            }
        }

        fn take_picture(&self) -> Option<neha_computer::Picture> {
            self.inner.take_picture()
        }

        fn read_bytes(
            &self,
            path: &str,
        ) -> impl std::future::Future<Output = Result<Vec<u8>, neha_computer::ByteError>> + Send
        {
            self.inner.read_bytes(path)
        }

        fn write_bytes(
            &self,
            path: &str,
            bytes: Vec<u8>,
        ) -> impl std::future::Future<Output = Result<(), neha_computer::ByteError>> + Send
        {
            self.inner.write_bytes(path, bytes)
        }
    }

    /// Installs a pause for one Bot's next memory write; returns (reached,
    /// release). The write holds the Space's write lock while it waits.
    pub fn pause_memory_write_for_test(
        bot: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        super::memory_pause::pause_for_test(bot)
    }

    /// Installs a pause before a Message takes a candidate Question's Bot gate.
    pub fn pause_question_for_test(
        bot: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        super::question_pause::pause_for_test(bot)
    }

    /// Installs a pause after one Bot's next memory write commits; returns
    /// (reached, release).
    pub fn pause_after_memory_write_for_test(
        bot: Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        super::memory_pause::pause_after_for_test(bot)
    }

    /// Loads the provider-native state a resumed step needs.
    pub async fn load_resume_continuation(
        store: &dyn neha_record_sql::store::RecordBackend,
        run: Id,
        resume: &mut Option<neha_loop::Resume>,
    ) -> Result<(), ApiError> {
        Ok(super::load_resume_continuation(store, run, resume).await?)
    }

    /// Verifies one action that started before the Space stopped.
    pub async fn verify_recovered_action<R: neha_computer::ComputerRuntime>(
        runtime: &R,
        action: &ActionView,
    ) -> Result<(String, Option<String>), String> {
        super::verify_recovered_action(runtime, action).await
    }
}
