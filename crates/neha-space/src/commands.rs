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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD;
#[cfg(test)]
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE,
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
    CommandCall, ComputerCreate, ComputerUpdate, McpSignInStart, ProviderProtocol, ThinkingLevel,
};
use rand::Rng as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::authenticator::Challenges;
use crate::blobs::Blobs;
use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::conversation::drafts::MessageDraft;
use crate::diagnostics::scrub_error;
pub(crate) use crate::dispatch::send::bot_handoff_message;
use crate::dispatch::send::message_send;
use crate::home::Home;
use crate::identity::{Account, Identity};
pub(crate) use crate::memory::{memory_entry_json, memory_limits_json, memory_used_json};
#[cfg(test)]
use crate::model::ModelClient;
#[cfg(test)]
use crate::runs::{MAX_TOOL_NAME_BYTES, mcp_call_identity_matches, plan_credential_request};

#[cfg(feature = "test-support")]
pub(crate) use crate::runs::memory_pause;

use crate::secrets::Secrets;
use crate::server::{ApiError, PairingAttempts};
use crate::state::{BotView, ComputerView, ModelView, ProviderView, RuleView, RunStatus, State};
use crate::store::{CommandRecord, Store};
use crate::workers::WorkerRuntime;

pub(crate) use crate::commit::{append, append_confirming, append_with_vault, apply, store_error};
// Keep the request-level entry point at its original commands path.
#[allow(unused_imports)]
pub(crate) use crate::commit::append_request;
pub(crate) use board::{schedule_group, task_transition_for_run};

use neha_computer::LocalRuntime;

mod accounts;
mod approvals;
mod board;
mod bots;
mod chats;
mod computers;
mod mcp;
mod memory;
mod notifications;
mod oauth_sign_in;
pub mod plane;
pub(crate) mod space_management;
pub use plane::CommandPlane;
mod page;
mod plugins;
mod preferences;
mod providers;
mod questions;
mod runs;
mod search;
mod skill;
mod standing;
mod vault;
#[cfg(test)]
use crate::plugins::PackageView;
#[cfg(test)]
use crate::runs::ExposedMcpTool;
pub use crate::runs::Finished;
pub(crate) use crate::runs::McpCatalog;
#[cfg(test)]
use crate::runs::RunLog;
#[cfg(test)]
use crate::runs::RunRecorder;
#[cfg(test)]
pub(crate) use crate::runs::allows_silent;
pub(crate) use crate::runs::known_usage;
pub(crate) use crate::runs::maybe_settle_legacy_command;
#[cfg(test)]
use crate::runs::{Compactor, PromptParts};
pub use crate::runs::{
    ContinuePlan, PendingRun, RecoveryPlan, fail_denied_run, fail_queued_run, resume_pending,
};
#[cfg(test)]
use crate::runs::{
    REPLAYED_MEMORY_RESULT, a_write_can_be_verified, append_replay, is_memory_call, is_plan_call,
    recorded_model_name,
};
#[cfg(test)]
use crate::runs::{pinned_access, resumed_access};
use accounts::{
    authenticator_confirm, authenticator_remove, authenticator_reset, authenticator_start,
    invitation_create, invitation_list, invitation_revoke, password_change, session_list,
    session_revoke, session_revoke_all, space_quotas_update, space_settings, space_update,
    user_list, user_set_role, user_transfer,
};
pub(crate) use approvals::claim_takeover_drafts;
use approvals::{
    approval_cards_in, approval_decide, control_release, rule_add, rule_remove, takeover_decide,
};
pub(crate) use bots::ensure_primary_bot;
use bots::{
    bot_create, bot_delete, bot_list, bot_move, bot_sharing, bot_show, bot_update,
    user_primary_bot_set,
};
pub use chats::file_upload;
use chats::{
    chat_list, chat_open, chat_read, conversation_list, conversation_read, file_list,
    group_bot_subscribe, group_create, group_delete, group_grant_revoke, group_grant_set,
    group_leave, group_list, group_member_add, group_member_remove, group_show, group_threads_list,
    record_file,
};
use computers::{
    DesktopUsage, computer_add, computer_admin_inventory, computer_admin_stop, computer_create,
    computer_delete, computer_rename, computer_reset, computer_revoke, computer_stop,
    computer_update, computer_wake, desktop_usage, device_approve, list_computers,
};
#[cfg(test)]
use mcp::mcp_view;
#[cfg(test)]
use mcp::recorded_working_directory;
#[cfg(test)]
use mcp::{StdioDeadline, selected_mcp_credential, stdio_spec};
use mcp::{bot_mcp, mcp_add, mcp_connect, mcp_list, mcp_reader_reachable, mcp_remove};
use memory::{memory_list, memory_remove};
#[cfg(test)]
use neha_loop::RunOutcome;
#[cfg(test)]
use neha_loop::model::Role as LoopRole;
#[cfg(test)]
use neha_loop::{RecordedCall as LoopCall, VaultAnswer};
use notifications::{notification_list, notification_mute, presence_report};
#[cfg(test)]
pub(crate) use oauth_sign_in::complete_sign_in;
pub(crate) use oauth_sign_in::{
    MAX_PENDING_SIGN_INS, PendingExchange, PendingSignIn, SIGN_IN_CANCELLED, SIGN_IN_EXPIRED,
    SIGN_IN_INCOMPLETE, SIGN_IN_REPLACED, SIGN_IN_TTL, SignInCommit, SignInStatus, SignInWrites,
    exchange_and_commit, sweep_sign_ins,
};
use page::{page_delete, page_library, page_rename, page_sharing, page_show};
#[cfg(test)]
use plugins::{
    MAX_REPORT_SKIPPED_LINE_BYTES, MAX_REPORT_SKIPPED_LINES, bound_skipped, install_read,
    publish_package, read_index_package, staging_dir, view_outcome,
};
use plugins::{
    plugin_browse, plugin_detail, plugin_install, plugin_install_index, plugin_list,
    plugin_preview, plugin_preview_index, plugin_remove, plugin_set_enabled,
};
use providers::{
    catalog_list, catalog_refresh, catalog_status, model_default, model_list, model_thinking_set,
    provider_add, provider_connect, provider_list, provider_refresh, provider_remove,
    provider_update,
};
use questions::question_decide;
#[cfg(test)]
use runs::RedactingRuntime;
#[cfg(any(test, feature = "test-support"))]
use runs::RunRuntime;
#[cfg(test)]
use runs::ScriptCall;
#[cfg(test)]
use runs::finish_completion;
#[cfg(test)]
use runs::may_stop_run;
use runs::offered_tools;
pub(crate) use runs::prepare_recovery;
#[cfg(test)]
use runs::prepare_resume;
pub(crate) use runs::stop_end_events;
#[cfg(test)]
use runs::{
    MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES, declaration_carries, mcp_declaration_fits,
    screens_offered_in,
};
#[cfg(test)]
use runs::{McpCallClient, VaultSelection};
#[cfg(test)]
use runs::{MemoryPrompt, compaction_span, history_messages_for_run, model_message};
#[cfg(test)]
use runs::{
    MemoryWrite, ambiguous_path, ambiguous_path_at, grant_folder, lasting_rule_path, lasting_scope,
    path_matches, path_matches_at, path_parent, plan_memory, resolve_action_path, rule_matches,
    rule_matches_at, under_root,
};
#[cfg(any(test, feature = "test-support"))]
use runs::{Scrubbed, redacted_result};
#[cfg(test)]
use runs::{UnreadableSecret, VaultValueRef, secret_environment};
#[cfg(test)]
use runs::{
    VaultRead, read_selected_vault_value, read_selected_vault_value_bounded, recorded_pictures,
};
#[cfg(test)]
use runs::{carries_credential, content_carries_vault, scrubbed_app_card, serialized_redacted};
#[cfg(test)]
use runs::{distinct_forms, percent_encoded, redaction_spans};
pub(crate) use runs::{finish_quiet_run, finish_run, resume_run};
#[cfg(test)]
use runs::{history_messages, memory_prompt, system_prompt};
#[cfg(test)]
use runs::{lasting_rule_path_at, path_covers, persistable_grant};
#[cfg(any(test, feature = "test-support"))]
use runs::{load_resume_continuation, verify_recovered_action};
#[cfg(test)]
use runs::{record_recovered_action, run_access, unrecoverable_action_reply};
use runs::{run_show, run_stop};
use search::search;
use skill::{bot_skill, skill_add, skill_remove, skills_list};
use standing::{
    history as standing_history, list as standing_list, remove as standing_remove,
    run_now as standing_run, update as standing_update,
};
#[cfg(test)]
use vault::vault_entry_readable;
use vault::{
    vault_decline, vault_list_json, vault_listing, vault_remove, vault_replace, vault_set,
    vault_submit, vault_update,
};

const RESULT_RUNNING: &str = "running";
pub(crate) const RESULT_QUEUED: &str = "queued";
const RUN_POLL: Duration = Duration::from_millis(100);
/// The answer one MCP call gives when its content hides the credential.
///
/// The same sentence covers every shape that can hide it (an image's bytes, a
/// resource's decoded blob), so a caller cannot tell which block did it.
const MCP_CREDENTIAL_REFUSAL: &str =
    "the MCP server's answer carried its credential, so nothing was recorded";
/// The answer one MCP call gives when its content hides a Vault value.
///
/// A binary payload cannot be redacted, so an answer that carries one is
/// refused whole instead of being staged with a Card that could publish it.
const MCP_VAULT_REFUSAL: &str =
    "the MCP server's answer carried a Vault value, so nothing was recorded";
/// The note a guarded action's successful result carries when its output is
/// withheld.
///
/// The text is deliberately neutral: the Model reads it, and a Vault diagnosis
/// would tell a Bot which entry became unreadable and invite it to probe. The
/// status still says what happened to the action.
const VAULT_WITHHELD_SUCCESS: &str = "the action ran, but its output was withheld";
/// The failure a guarded action records when its output is withheld.
///
/// Neutral for the same reason as [`VAULT_WITHHELD_SUCCESS`]: no Vault
/// diagnosis reaches the Model.
const VAULT_WITHHELD_FAILURE: &str = "the action failed, and its output was withheld";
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
    pub bytes: Vec<u8>,
}

/// The Space connections one command handler reads and writes through.
pub struct CommandContext<'a> {
    /// The record.
    pub store: &'a Store,
    /// The in-process projection.
    pub state: &'a Mutex<State>,
    /// The Space's home.
    pub home: &'a Home,
    /// The File store.
    pub blobs: &'a Blobs,
    /// The Provider keys.
    pub secrets: &'a Secrets,
    /// Accounts, device tokens, and pairings.
    pub identity: &'a Identity,
    /// The sign-in second steps waiting for a code, and the confirmation
    /// attempts each account made.
    pub authenticators: &'a Challenges,
    /// The live Computer channels.
    pub links: &'a ComputerLinks,
    /// The screens clients are watching.
    pub screens: &'a crate::screens::Screens,
    /// Live desktop leases and session time zones.
    pub presence: &'a crate::presence::Presence,
    /// The WebSocket connection this command arrived on.
    pub connection: Id,
    /// The Space's pairing attempts.
    pub pairings: &'a tokio::sync::Mutex<PairingAttempts>,
    /// Serializes answers and rule changes, so two clients cannot decide one
    /// approval or add one rule twice.
    pub approvals: &'a tokio::sync::Mutex<()>,
    /// Serializes Group membership and sends, in Group-id order.
    pub groups: &'a GroupLocks,
    /// Serializes Board attachment changes and deletion, including a Group
    /// created while a deletion is deciding its audience.
    pub board_attachments: &'a tokio::sync::Mutex<()>,
    /// Serializes Computer creation and Bot assignment, so an exclusive
    /// Computer cannot take two Bots and a create cannot race a move.
    pub computer_assignments: &'a tokio::sync::Mutex<()>,
    /// Serializes a management write with the moment its authority is taken
    /// away. A Bot that loses `manage_bots` cannot finish a write that started
    /// under the old answer.
    pub management: &'a tokio::sync::Mutex<()>,
    /// Whether the caller already holds the management lock.
    pub(crate) management_held: bool,
    /// Whether this Space runs Hosted Computers in worker containers. It
    /// changes how a Hosted Computer is created and how its online state is
    /// reported, not the record.
    pub workers: bool,
    /// The worker runtime, when this Space runs managed Desktops.
    pub worker: Option<&'a crate::workers::WorkerRuntime>,
    /// Serializes Provider writes: a refresh reads the record's default before
    /// its HTTP call and writes after it, so nothing else may write a Provider
    /// in between.
    pub provider_writes: &'a tokio::sync::Mutex<()>,
    /// Serializes a Provider write's append with a queued Run's snapshot and
    /// recorded start; a write holds it only for its append.
    pub provider_commit: &'a tokio::sync::Mutex<()>,
    /// Serializes changes to the Space's libraries: skills, MCP servers, and
    /// packages. One mutex covers every one of them, so a decision that reads
    /// what the Space offers and appends the change cannot interleave with
    /// another such decision.
    pub library: &'a tokio::sync::Mutex<()>,
    /// Serializes role changes and the transfer. The authorization check, the
    /// event, and the account rows must not interleave: two valid commands
    /// could otherwise append events the record's own projection refuses.
    pub roles: &'a tokio::sync::Mutex<()>,
    /// The run queue. A command that changes a Bot's authority takes the Bot's
    /// admit lock, so its read and its event cannot interleave with a run
    /// start's read and event: the record's order then decides which access a
    /// run pins.
    pub runs: &'a crate::runs::RunQueue,
    /// The clock and limit for unattended waiting requests.
    pub expiry: crate::expiry::Expiry,
    /// Standing Work limits and serialized firing decisions.
    pub(crate) standing: &'a crate::standing::StandingControl,
    /// The live event stream a command may broadcast on.
    pub events: &'a tokio::sync::broadcast::Sender<Event>,
    /// Tells the sockets a command ended their session.
    pub revocations: &'a tokio::sync::broadcast::Sender<Id>,
    /// The models.dev catalog and its cache.
    pub catalog: &'a CatalogStore,
    /// Where this Space may install a package from.
    pub plugins: &'a crate::config::PluginsConfig,
    /// The package indexes this Space has read, with when.
    ///
    /// The field keeps its original public name for source compatibility.
    pub plugin_indexes: &'a crate::package_index::PackageIndexCache,
    /// The browser sign-ins the Space is waiting on, by sign-in.
    pub(crate) signins: &'a tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    /// Serializes the planning of one sign-in start, so two deliveries of one
    /// command cannot both discover and register before either records its
    /// answer. It never covers the `library` lock, which sign-in completion
    /// takes after the network step.
    pub(crate) signin_start: &'a tokio::sync::Mutex<()>,
    /// The OAuth client that plans and finishes a browser sign-in.
    pub oauth: &'a crate::oauth::OAuthClient,
    /// The origin the browser client uses to reach this Space.
    pub browser_origin: String,
    /// Who signs this Space's Users in.
    pub auth_mode: &'a crate::server::AuthMode,
}

impl From<crate::conversation::Error> for ApiError {
    fn from(error: crate::conversation::Error) -> Self {
        match error {
            crate::conversation::Error::NotFound(message) => ApiError::not_found(message),
            crate::conversation::Error::InvalidArgument(message) => {
                ApiError::invalid_argument(message)
            }
        }
    }
}

/// Per-Group locks held across a membership decision and its record append.
#[derive(Debug, Default)]
pub struct GroupLocks {
    locks: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
}

impl GroupLocks {
    /// Locks Groups in a stable order.
    pub async fn lock_many(&self, groups: &[Id]) -> Vec<tokio::sync::OwnedMutexGuard<()>> {
        let mut ids = groups.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut guards = Vec::with_capacity(ids.len());
        for id in ids {
            let lock = {
                let mut locks = self.locks.lock().expect("Group locks");
                Arc::clone(
                    locks
                        .entry(id)
                        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
                )
            };
            guards.push(lock.lock_owned().await);
        }
        guards
    }
}

/// Returns whether a command changes a credential a delegated Account owns.
fn changes_local_identity(command: &CommandCall) -> bool {
    matches!(
        command,
        CommandCall::AuthenticatorStart
            | CommandCall::AuthenticatorConfirm { .. }
            | CommandCall::AuthenticatorRemove { .. }
            | CommandCall::AuthenticatorReset { .. }
            | CommandCall::PasswordChange { .. }
            | CommandCall::SessionList
            | CommandCall::SessionRevoke { .. }
            | CommandCall::SessionRevokeAll
            | CommandCall::InvitationCreate
            | CommandCall::InvitationCreateLabeled { .. }
            | CommandCall::InvitationList
            | CommandCall::InvitationRevoke { .. }
            | CommandCall::DeviceApprove { .. }
    )
}

/// Runs one command for an account.
pub async fn execute(
    context: &CommandContext<'_>,
    account: &Account,
    session: &crate::identity::Session,
    command_id: Id,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    // A delegated Space has no local credential authority. The command
    // surface must refuse these even though their HTTP routes are absent:
    // a client can send any command over its socket.
    if context.auth_mode.is_delegated() && changes_local_identity(&command) {
        return Err(ApiError::forbidden(
            "this Space signs in through its Account; manage credentials there",
        ));
    }
    // A password command's fingerprint is keyed by the Space's own secret, so
    // a retry with the same payload matches while the command table holds
    // nothing a password guess could confirm.
    let fingerprint = match &command {
        CommandCall::PasswordChange { .. } => {
            // The caller and command id are part of what is keyed, so another
            // account's command id cannot match this caller's request.
            bound_fingerprint(
                context.secrets,
                "password-change",
                command_id,
                account.id,
                &command,
            )?
        }
        // A Vault command carries a value the record never keeps. Its
        // fingerprint is keyed with the Space's master key, and the caller and
        // command id are part of what is keyed: a stolen command table cannot
        // confirm a guessed short value offline, and another account reusing a
        // recorded command id can neither match nor learn from the mismatch.
        CommandCall::VaultSet(_)
        | CommandCall::VaultSubmit { .. }
        | CommandCall::VaultReplace { .. } => {
            bound_fingerprint(context.secrets, "vault", command_id, account.id, &command)?
        }
        _ => fingerprint(&command)?,
    };
    // The record decides a role; the account row is what authenticates the
    // call. A change that reached the record but not the row must not make a
    // demoted Admin keep acting or refuse the new Owner.
    let account = account_with_recorded_role(context.state, account)?;
    let account = &account;

    match command {
        CommandCall::NotificationList => notification_list(context, account),
        CommandCall::NotificationMute { scope, muted } => {
            notification_mute(context, account, command_id, fingerprint, scope, muted).await
        }
        CommandCall::PreferenceList => preferences::preference_list(context, account),
        CommandCall::PreferenceSet { in_flight_mode } => {
            preferences::preference_set(context, account, command_id, fingerprint, in_flight_mode)
                .await
        }
        CommandCall::UserPrimaryBotSet { bot } => {
            user_primary_bot_set(context, account, command_id, fingerprint, bot).await
        }
        CommandCall::PresenceReport {
            active,
            conversation,
        } => presence_report(context, account, active, conversation),
        CommandCall::StandingWorkList { bot } => standing_list(context, account.id, bot),
        CommandCall::StandingWorkUpdate(arguments) => {
            standing_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::StandingWorkRemove { work } => {
            standing_remove(context, account, command_id, fingerprint, work).await
        }
        CommandCall::StandingWorkRun { work } => {
            standing_run(context, account, command_id, fingerprint, work).await
        }
        CommandCall::StandingWorkHistory { work, limit } => {
            standing_history(context, account.id, work, limit)
        }
        CommandCall::ProviderAdd(arguments) => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin connects a Provider"));
            }
            provider_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderConnect(arguments) => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin connects a Provider"));
            }
            provider_connect(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderRefresh { provider } => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin refreshes a Provider"));
            }
            provider_refresh(context, account, command_id, fingerprint, provider).await
        }
        CommandCall::ProviderUpdate(arguments) => {
            if !account.is_admin {
                return Err(ApiError::forbidden(
                    "only the Admin replaces a Provider's key",
                ));
            }
            provider_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderRemove { provider } => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin removes a Provider"));
            }
            provider_remove(context, account, command_id, fingerprint, provider).await
        }
        CommandCall::CatalogList => catalog_list(context).await,
        CommandCall::CatalogStatus => catalog_status(context).await,
        CommandCall::CatalogRefresh => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin refreshes the catalog"));
            }
            catalog_refresh(context, account, command_id, fingerprint).await
        }
        CommandCall::ProviderList => provider_list(context),
        CommandCall::ModelList => model_list(context),
        CommandCall::ModelDefault { model } => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin sets the default Model"));
            }
            model_default(context, account, command_id, fingerprint, model).await
        }
        CommandCall::ModelThinkingSet { model, levels } => {
            if !account.is_admin {
                return Err(ApiError::forbidden(
                    "only the Admin changes a Model's thinking levels",
                ));
            }
            model_thinking_set(context, account, command_id, fingerprint, model, levels).await
        }
        CommandCall::ComputerAdd { code } => {
            computer_add(context, account, command_id, fingerprint, code).await
        }
        CommandCall::ComputerList => read(context.state, |state| {
            list_computers(state, context.links, context.worker, account.id)
        }),
        CommandCall::ComputerCreate(arguments) => {
            computer_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ComputerUpdate(arguments) => {
            computer_update(context, account, command_id, fingerprint, arguments).await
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
        CommandCall::ComputerCapabilities => read(context.state, |state| {
            // A Space without workers runs no Desktop, so no quota applies and
            // nothing counts against one.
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
                |worker| desktop_usage(state, worker.limits(), account.id),
            );
            Ok(json!({
                "desktops": context.worker.is_some(),
                "limit": limit,
                "used": used,
                "space_limit": space_limit,
                "space_used": space_used,
                "always_on": context.worker.is_some_and(|worker| worker.always_on()),
            }))
        }),
        CommandCall::ComputerWake { computer } => computer_wake(context, account, computer).await,
        CommandCall::ComputerStop { computer } => computer_stop(context, account, computer).await,
        CommandCall::ComputerAdminInventory => computer_admin_inventory(context, account),
        CommandCall::ComputerAdminStop { computer } => {
            computer_admin_stop(context, account, computer).await
        }
        CommandCall::ComputerDelete { computer } => {
            computer_delete(context, account, command_id, fingerprint, computer).await
        }
        CommandCall::DeviceApprove { code } => {
            device_approve(context, account, command_id, fingerprint, code).await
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
        CommandCall::BotList => bot_list(context, account),
        CommandCall::BotShow { bot } => bot_show(context, account, bot),
        CommandCall::ChatList => chat_list(context, account),
        CommandCall::ConversationList => conversation_list(context, account),
        CommandCall::GroupCreate(arguments) => {
            group_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::GroupList => group_list(context, account),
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
        CommandCall::GroupThreadsList { group } => group_threads_list(context, account, group),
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
        CommandCall::TaskCreate {
            group,
            text,
            assignee,
            tags,
            needs,
        } => {
            board::task_create(
                context,
                account,
                command_id,
                fingerprint,
                group,
                text,
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskPromote {
            message,
            assignee,
            tags,
            needs,
        } => {
            board::task_promote(
                context,
                account,
                command_id,
                fingerprint,
                message,
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskUpdate {
            task,
            clear_assignee,
            assignee,
            tags,
            needs,
        } => {
            board::task_update(
                context,
                account,
                command_id,
                fingerprint,
                task,
                clear_assignee.unwrap_or(false),
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskList { group, board } => board::task_list(context, account, group, board),
        CommandCall::TaskShow { task } => board::task_show(context, account, task),
        CommandCall::TaskCancel { task } => {
            board::task_cancel(context, account, command_id, fingerprint, task).await
        }
        CommandCall::TaskReopen { task } => {
            board::task_reopen(context, account, command_id, fingerprint, task).await
        }
        CommandCall::BoardCreate {
            name,
            claimants,
            tags,
        } => {
            board::board_create(
                context,
                account,
                command_id,
                fingerprint,
                name,
                claimants,
                tags,
            )
            .await
        }
        CommandCall::BoardUpdate {
            board,
            name,
            claimants,
            tags,
        } => {
            board::board_update(
                context,
                account,
                command_id,
                fingerprint,
                board,
                name,
                claimants,
                tags,
            )
            .await
        }
        CommandCall::BoardDelete { board } => {
            board::board_delete(context, account, command_id, fingerprint, board).await
        }
        CommandCall::BoardList => board::board_list(context, account),
        CommandCall::BoardShow { board } => board::board_show(context, account, board),
        CommandCall::GroupBoardSet { group, board } => {
            board::group_board_set(context, account, command_id, fingerprint, group, board).await
        }
        CommandCall::ChatOpen { bot } => {
            chat_open(context, account, command_id, fingerprint, bot).await
        }
        CommandCall::FileList { chat } => file_list(context, account, chat),
        CommandCall::PageShow { page } => page_show(context, account, page),
        CommandCall::PageLibrary { bot } => page_library(context, account, bot),
        CommandCall::PageRename { page, title } => {
            page_rename(context, account, command_id, fingerprint, page, title).await
        }
        CommandCall::PageSharing { page, access } => {
            page_sharing(context, account, command_id, fingerprint, page, access).await
        }
        CommandCall::PageDelete { page } => {
            page_delete(context, account, command_id, fingerprint, page).await
        }
        CommandCall::ChatRead { chat, from } => chat_read(context, account, chat, from),
        CommandCall::ConversationRead {
            conversation,
            from,
            thread,
        } => conversation_read(context, account, conversation, from, thread),
        CommandCall::Search(arguments) => read(context.state, |state| {
            serde_json::to_value(search(state, account.id, &arguments)?).map_err(json_error)
        }),
        CommandCall::MessageSend(arguments) => {
            message_send(
                context,
                account,
                session.id,
                command_id,
                fingerprint,
                arguments,
            )
            .await
        }
        CommandCall::RunStop { run } => {
            run_stop(context, account, command_id, fingerprint, run).await
        }
        CommandCall::RunShow { run } => run_show(context, account, run),
        CommandCall::ApprovalList { chat } => read(context.state, |state| {
            let mut shown = Vec::new();
            if chat.is_none_or(|id| state.chats.contains_key(&id)) {
                shown.extend(
                    state
                        .approvals_for(account.id, chat)
                        .into_iter()
                        .filter(|view| state.chats.contains_key(&view.chat))
                        .map(|view| serde_json::to_value(view).map_err(json_error))
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            if let Some(group) = chat {
                if state.groups.contains_key(&group) {
                    state
                        .reads_group(group, account.id)
                        .ok_or_else(|| ApiError::not_found("no such Group"))?;
                    shown.extend(approval_cards_in(state, group, account.id)?);
                }
            } else {
                for id in &state.group_order {
                    if state.reads_group(*id, account.id).is_some() {
                        shown.extend(approval_cards_in(state, *id, account.id)?);
                    }
                }
            }
            serde_json::to_value(shown).map_err(json_error)
        }),
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting,
        } => {
            approval_decide(
                context,
                account,
                command_id,
                fingerprint,
                approval,
                allow,
                lasting,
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
            )
            .await
        }
        CommandCall::QuestionList { conversation } => read(context.state, |state| {
            if !state.reads_conversation(conversation, account.id) {
                return Err(ApiError::not_found("no such Conversation"));
            }
            let views = state
                .questions_in(conversation)
                .into_iter()
                .map(|view| serde_json::to_value(view).map_err(json_error))
                .collect::<Result<Vec<_>, _>>()?;
            serde_json::to_value(views).map_err(json_error)
        }),
        CommandCall::TakeoverDecide {
            run,
            request,
            take_control,
        } => {
            takeover_decide(
                context,
                account,
                command_id,
                fingerprint,
                run,
                request,
                take_control,
            )
            .await
        }
        CommandCall::ControlRelease { bot } => {
            control_release(context, account, command_id, fingerprint, bot).await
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
                    value["server_name"] = json!(state.mcp(server).map(|view| view.name.clone()));
                }
                shown.push(value);
            }
            Ok(Value::Array(shown))
        }),
        CommandCall::RuleAdd {
            bot,
            effect,
            tool,
            command_prefix,
            path_prefix,
            skill,
            script,
            server,
        } => {
            rule_add(
                context,
                account,
                command_id,
                fingerprint,
                bot,
                effect,
                tool,
                command_prefix,
                path_prefix,
                skill,
                script,
                server,
            )
            .await
        }
        CommandCall::RuleRemove { rule } => {
            rule_remove(context, account, command_id, fingerprint, rule).await
        }
        CommandCall::McpAdd(arguments) => {
            mcp_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::McpList => mcp_list(context, account).await,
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
        CommandCall::PluginInstall { source } => {
            plugin_install(context, account, command_id, fingerprint, source, None).await
        }
        CommandCall::PluginInstallPinned { source, digest } => {
            plugin_install(
                context,
                account,
                command_id,
                fingerprint,
                source,
                Some(digest),
            )
            .await
        }
        CommandCall::PluginDetail { plugin } => plugin_detail(context, account, plugin),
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
            )
            .await
        }
        CommandCall::PluginList => plugin_list(context, account),
        CommandCall::PluginRemove { plugin } => {
            plugin_remove(context, account, command_id, fingerprint, plugin).await
        }
        CommandCall::PluginEnable { plugin } => {
            plugin_set_enabled(context, account, command_id, fingerprint, plugin, true).await
        }
        CommandCall::PluginDisable { plugin } => {
            plugin_set_enabled(context, account, command_id, fingerprint, plugin, false).await
        }
        CommandCall::MemoryList { bot } => read(context.state, |state| {
            let bot = state
                .can_use_bot(bot, account.id)
                .ok_or_else(|| ApiError::not_found("no such Bot"))?;
            memory_list(state, bot, account.id)
        }),
        CommandCall::MemoryRemove { bot, memory } => {
            memory_remove(context, account, command_id, fingerprint, bot, memory).await
        }
        CommandCall::VaultList { chat } => {
            // The projection is read under the lock; the readable probes query
            // SQLite after it is released and re-read only changed entries.
            let listing = {
                let state = context
                    .state
                    .lock()
                    .map_err(|_| ApiError::internal("state lock"))?;
                vault_listing(&state, account.id, chat)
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
                value.into_inner(),
            )
            .await
        }
        CommandCall::VaultDecline { request } => {
            vault_decline(context, account, command_id, fingerprint, request).await
        }
        CommandCall::VaultUpdate(arguments) => {
            vault_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::VaultReplace { entry, value } => {
            vault_replace(
                context,
                account,
                command_id,
                fingerprint,
                entry,
                value.into_inner(),
            )
            .await
        }
        CommandCall::SpaceSettings => space_settings(context),
        CommandCall::SpaceUpdate {
            welcome_bot,
            standing_work_paused,
        } => {
            space_update(
                context,
                account,
                command_id,
                fingerprint,
                welcome_bot,
                standing_work_paused,
            )
            .await
        }
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user,
            desktops_per_space,
        } => {
            space_quotas_update(
                context,
                account,
                command_id,
                fingerprint,
                desktops_per_user,
                desktops_per_space,
            )
            .await
        }
        CommandCall::UserList => user_list(context).await,
        CommandCall::InvitationCreate => {
            invitation_create(context, account, command_id, fingerprint, "").await
        }
        CommandCall::InvitationCreateLabeled { label } => {
            invitation_create(context, account, command_id, fingerprint, &label).await
        }
        CommandCall::InvitationList => invitation_list(context, account).await,
        CommandCall::AuthenticatorStart => {
            authenticator_start(context, account, command_id, &fingerprint).await
        }
        CommandCall::AuthenticatorConfirm { code } => {
            authenticator_confirm(context, account, command_id, &fingerprint, &code).await
        }
        CommandCall::AuthenticatorRemove { code } => {
            authenticator_remove(context, account, command_id, &fingerprint, &code).await
        }
        CommandCall::AuthenticatorReset { user } => {
            authenticator_reset(context, account, command_id, &fingerprint, user).await
        }
        CommandCall::InvitationRevoke { invitation } => {
            invitation_revoke(context, account, command_id, fingerprint, invitation).await
        }
        CommandCall::UserSetRole { user, role } => {
            user_set_role(context, account, command_id, fingerprint, user, role).await
        }
        CommandCall::UserTransfer { user } => {
            user_transfer(context, account, command_id, fingerprint, user).await
        }
        CommandCall::SessionList => session_list(context, account, session.id).await,
        CommandCall::SessionRevoke { session: revoked } => {
            session_revoke(
                context,
                account,
                session.id,
                command_id,
                fingerprint,
                revoked,
            )
            .await
        }
        CommandCall::SessionRevokeAll => {
            session_revoke_all(context, account, session.id, command_id, fingerprint).await
        }
        CommandCall::PasswordChange { current, new } => {
            password_change(
                context,
                account,
                session.id,
                command_id,
                fingerprint,
                current,
                new,
            )
            .await
        }
    }
}

/// Returns the account with the role the record gives it.
///
/// The account row authenticates who is calling; the record decides what the
/// caller may do. A role change writes both, but a crash between the two
/// leaves the row behind, and this closes that gap for every command.
fn account_with_recorded_role(
    state: &Mutex<State>,
    account: &Account,
) -> Result<Account, ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    let Some(user) = state.users.get(&account.id) else {
        return Err(ApiError::forbidden(
            "this account is not a User of the Space",
        ));
    };
    let mut account = account.clone();
    account.role = user.role;
    account.is_admin = user.role.administers();

    Ok(account)
}

/// Starts a browser sign-in for an MCP server.
///
/// The command resolves where the sign-in's credential belongs and plans the
/// browser flow. The answer names a first-party URL the browser opens; the
/// bind route there starts the flow, and the callback route finishes it. A
/// command line may name a loopback redirect of its own instead, in which
/// case [`CommandCall::McpSignInFinish`] finishes the flow. The plan lives in
/// memory, so a Space restart drops every sign-in.
///
/// The answer is recorded under the command so a redelivery is answered with
/// the same sign-in instead of planning a second flow.
async fn mcp_sign_in_start(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: McpSignInStart,
) -> Result<Outcome, ApiError> {
    // Two deliveries of one command can run at once on different sockets. The
    // first one plans discovery, registration, and the pending flow; the
    // second waits here, then finds the recorded answer instead of planning a
    // second flow and a second external registration. This is the sign-in
    // start's own lock, not the library's: it is held across discovery, but a
    // sign-in that finishes later takes the library lock only after the
    // network step.
    let _start = context.signin_start.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(start_replay(outcome));
    }
    let McpSignInStart {
        server,
        name,
        url,
        scope,
        redirect_uri,
    } = arguments;
    // An existing server keeps the name and address the Space connected, and
    // takes the caller's own credential unless the Admin asks for the Space's.
    // A new server is named and addressed here and enters the record only when
    // its sign-in finishes.
    let (target, name, url, scope, headers) = match server {
        Some(server) => {
            if name.is_some() || url.is_some() {
                return Err(ApiError::invalid_argument(
                    "an existing MCP server keeps the name and address the Space connected",
                ));
            }
            let existing = {
                let state = context
                    .state
                    .lock()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state.mcp(server).cloned()
            };
            let Some(existing) = existing else {
                return Err(ApiError::not_found("no such MCP server"));
            };
            let scope = match scope {
                Some(neha::record::McpScope::Space) => {
                    // The Space's credential belongs to the Admin, and only a
                    // server the Space connected has one.
                    if !account.is_admin || existing.scope != neha::record::McpScope::Space {
                        return Err(ApiError::forbidden(
                            "only the Admin connects an MCP server for the Space, and only the \
                             Space's own server holds its credential",
                        ));
                    }
                    neha::record::McpScope::Space
                }
                Some(neha::record::McpScope::User) | None => {
                    if existing.scope == neha::record::McpScope::User
                        && existing.user != Some(account.id)
                    {
                        return Err(ApiError::forbidden(
                            "only the User who connected an MCP server signs in to it",
                        ));
                    }
                    neha::record::McpScope::User
                }
            };
            let Some(url) = existing.url else {
                return Err(ApiError::invalid_argument(
                    "a stdio MCP server has no address to sign in to",
                ));
            };
            (Some(server), None, url, scope, existing.headers)
        }
        None => {
            let (Some(name), Some(url)) = (name, url) else {
                return Err(ApiError::invalid_argument(
                    "a new MCP server needs a name and an address",
                ));
            };
            let name = name.trim().to_owned();
            if !neha::record::McpServerAdded::valid_name(&name) {
                return Err(ApiError::invalid_argument(format!(
                    "an MCP server name is 1 to {} letters, digits, or hyphens",
                    neha::record::MAX_MCP_NAME_BYTES
                )));
            }
            let url = url.trim().to_owned();
            if !neha::record::McpServerAdded::valid_url(&url) {
                return Err(ApiError::invalid_argument(
                    "an MCP server's address is https, or http on the Space's own loopback",
                ));
            }
            // The address a sign-in discovers from is where the server
            // answers; a query a caller wrote may carry a credential.
            if url.contains('?') {
                return Err(ApiError::invalid_argument(
                    "an MCP server's address carries no user information, query string, or \
                     fragment",
                ));
            }
            let scope = match scope {
                Some(neha::record::McpScope::Space) => {
                    if !account.is_admin {
                        return Err(ApiError::forbidden(
                            "only the Admin connects an MCP server for the Space",
                        ));
                    }
                    neha::record::McpScope::Space
                }
                Some(neha::record::McpScope::User) => neha::record::McpScope::User,
                None if account.is_admin => neha::record::McpScope::Space,
                None => neha::record::McpScope::User,
            };
            {
                let state = context
                    .state
                    .lock()
                    .map_err(|_| ApiError::internal("state lock"))?;
                if state.mcp_named(&name).is_some() {
                    return Err(ApiError::invalid_argument(
                        "the Space already holds an MCP server under this name",
                    ));
                }
                if state.mcps.len() >= crate::state::MAX_MCP_SERVERS {
                    return Err(ApiError::invalid_argument(format!(
                        "a Space connects at most {} MCP servers",
                        crate::state::MAX_MCP_SERVERS
                    )));
                }
            }
            (
                None,
                Some(name),
                url,
                scope,
                std::collections::BTreeMap::new(),
            )
        }
    };
    // A command line owns its loopback receiver, so it names the redirect base
    // the browser returns to and finishes the flow itself. Every other flow
    // comes back to the Space's own origin, the one a first-party cookie and
    // the Host guard name. The OAuth client appends the discovered issuer's
    // key and `/callback` to the base, so one base serves several issuers
    // without letting one issuer's response reach another's flow.
    let (redirect_base, cli) = match redirect_uri {
        Some(redirect) => {
            let redirect = redirect.trim().to_owned();
            let Some(base) = loopback_redirect_base(&redirect) else {
                return Err(ApiError::invalid_argument(
                    "a command line sign-in's redirect is http on a loopback address with a port",
                ));
            };
            (base, true)
        }
        None => (
            format!(
                "{}/api/mcp/signin",
                context.browser_origin.trim_end_matches('/')
            ),
            false,
        ),
    };
    let plan = context
        .oauth
        .begin(&url, &redirect_base, &headers)
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    // The browser opens a first-party URL on the Space's origin, so the nonce
    // cookie set there is the initiating browser's: a completion forwarded to
    // another browser carries no cookie and is refused. A command line flow
    // binds the same way, but its browser need not hold a Space session: the
    // command that started it is the authenticated initiator.
    let sign_in = Id::new();
    let bind_url = format!(
        "{}/api/mcp/signin/bind?sign_in={sign_in}",
        context.browser_origin.trim_end_matches('/')
    );
    let nonce = random_nonce();
    {
        let mut signins = context.signins.lock().await;
        sweep_sign_ins(&mut signins);
        // One account has one active browser sign-in at a time: a second
        // browser flow would otherwise leave the user unsure which consent
        // window is which, and both flows could race for the same credential.
        // The bind route names each flow's nonce cookie after the flow, so a
        // stale response can no longer disturb the newer binding; keeping a
        // single active flow is the UI rule, not a cookie constraint. A new
        // browser flow replaces every browser flow of its account that is
        // still pending or exchanging, whose callback is then refused and
        // whose poll reads one fixed sentence. An exchanging flow's token is
        // discarded when its exchange returns: its delivery finds the
        // replacement's terminal status under the sign-ins lock and commits
        // nothing. A command line flow owns its own loopback receiver and
        // never shares that cookie, so it replaces nothing.
        if !cli {
            for pending in signins.values_mut() {
                if !pending.cli
                    && pending.account == account.id
                    && matches!(
                        pending.status,
                        SignInStatus::Pending | SignInStatus::Executing
                    )
                {
                    pending.plan.state.clear();
                    pending.status = SignInStatus::Failed {
                        reason: SIGN_IN_REPLACED.to_owned(),
                    };
                }
            }
        }
        // Keep the Space's memory bounded. A sign-in past the limit is
        // dropped: its client then reads a failed sign-in and its callback
        // refuses the state.
        while signins.len() >= MAX_PENDING_SIGN_INS {
            let Some(oldest) = signins
                .iter()
                .min_by_key(|(_, pending)| pending.created_at)
                .map(|(sign_in, _)| *sign_in)
            else {
                break;
            };
            signins.remove(&oldest);
        }
        signins.insert(
            sign_in,
            PendingSignIn {
                account: account.id,
                server: target,
                name,
                url,
                scope,
                plan,
                nonce,
                cli,
                created_at: Instant::now(),
                status: SignInStatus::Pending,
            },
        );
    }
    // Record the answer before it is returned, so a redelivery reads the same
    // sign-in instead of planning a second flow that could rotate the
    // credential again. The record also holds the owner a replay checks.
    let answer = sign_in_start_answer(sign_in, &bind_url);
    let stored = json!({
        "sign_in": sign_in,
        "url": bind_url,
        "user": account.id,
    });
    if let Err(error) = context
        .store
        .record_command_result(command_id, &fingerprint, stored)
        .await
    {
        context.signins.lock().await.remove(&sign_in);
        return Err(store_error(error));
    }
    // A concurrent delivery of this command may have recorded its answer
    // first: answer that one and drop the flow this delivery planned.
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await?
        && outcome.result.get("sign_in") != answer.get("sign_in")
    {
        context.signins.lock().await.remove(&sign_in);
        return Ok(start_replay(outcome));
    }

    Ok(Outcome {
        committed: None,
        result: answer,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The answer `mcp_sign_in_start` returns and a replay repeats.
fn sign_in_start_answer(sign_in: Id, url: &str) -> Value {
    json!({"sign_in": sign_in, "url": url})
}

/// Removes the recorded owner from a replayed start answer.
///
/// The owner is in the record so a replay is checked against the account; it
/// is not part of the answer a client reads.
fn start_replay(mut outcome: Outcome) -> Outcome {
    if let Some(result) = outcome.result.as_object_mut() {
        result.remove("user");
    }
    outcome
}

/// The origin a command line's loopback redirect names, when it may receive a
/// browser.
///
/// The command line owns a loopback receiver, so its redirect is plain HTTP on
/// a loopback address with an explicit port. A remote address would let another
/// machine receive the authorization code, and a TLS listener is not what a
/// command line serves. Only the origin is kept: the OAuth client appends the
/// issuer's key and `/callback` to it, and the command line's receiver accepts
/// any callback path.
fn loopback_redirect_base(redirect: &str) -> Option<String> {
    let url = reqwest::Url::parse(redirect).ok()?;
    let loopback = url.scheme() == "http"
        && url.host_str().is_some_and(|host| {
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
        })
        && url.port().is_some_and(|port| port != 0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    if !loopback {
        return None;
    }

    Some(url.origin().ascii_serialization())
}

/// A fresh nonce for one browser flow: 32 random bytes, base64url without
/// padding.
fn random_nonce() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

/// Answers what became of a browser sign-in.
///
/// Only the account that started a sign-in may read it. Another account reads
/// "not found" so the answer cannot confirm that a sign-in exists.
async fn mcp_sign_in_status(
    context: &CommandContext<'_>,
    account: &Account,
    sign_in: Id,
) -> Result<Outcome, ApiError> {
    Ok(Outcome {
        committed: None,
        result: sign_in_status_result(context, account, sign_in).await?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Builds the answer one account's poll of a sign-in reads.
///
/// A finished sign-in is connected when a call by this account would reach the
/// server with the credential it would find: a stored token alone claims
/// nothing.
async fn sign_in_status_result(
    context: &CommandContext<'_>,
    account: &Account,
    sign_in: Id,
) -> Result<Value, ApiError> {
    let (state, server, reason, finished) = {
        let mut signins = context.signins.lock().await;
        sweep_sign_ins(&mut signins);
        let Some(pending) = signins.get(&sign_in) else {
            return Err(ApiError::not_found("no such MCP sign-in"));
        };
        if pending.account != account.id {
            return Err(ApiError::not_found("no such MCP sign-in"));
        }
        let (state, server, reason) = match &pending.status {
            // An admitted flow is still in flight: its callback or command
            // line finish is exchanging the code, so its client keeps reading
            // the same pending answer it read before.
            SignInStatus::Pending | SignInStatus::Executing => ("pending", pending.server, None),
            SignInStatus::Finished { server } => ("finished", Some(*server), None),
            SignInStatus::Failed { reason } => ("failed", pending.server, Some(reason.clone())),
        };
        let finished = match &pending.status {
            SignInStatus::Finished { server } => Some(*server),
            SignInStatus::Pending | SignInStatus::Executing | SignInStatus::Failed { .. } => None,
        };
        (state, server, reason, finished)
    };
    // A finished sign-in is connected when a call by this account would reach
    // the server; it reports the same reachability `mcp_list` does.
    let connected = match finished {
        Some(server) => mcp_reader_reachable(context, server, account.id).await?,
        None => false,
    };

    Ok(json!({
        "sign_in": sign_in,
        "state": state,
        "server": server,
        "connected": connected,
        "reason": reason,
    }))
}

/// Whether an authorization response's `iss` fits the plan.
///
/// RFC 9207's `iss` names the authorization server that answered. A present
/// value must equal the plan's issuer byte for byte, whatever the metadata
/// said. An absent value is admitted only when the authorization server's
/// metadata did not advertise `authorization_response_iss_parameter_supported`:
/// a server that promised the parameter would leave a mix-up undetectable if
/// the omission were tolerated. Both the browser callback and the command
/// line's finish read this one rule.
pub(crate) fn accepts_response_issuer(plan: &crate::oauth::SignInPlan, iss: Option<&str>) -> bool {
    match iss {
        Some(iss) => iss == plan.issuer,
        None => !plan.iss_required,
    }
}

/// What one command line finish decides to do.
///
/// The decision is taken under the sign-ins lock, so a redelivery of the same
/// finish cannot race the delivery that finished the flow.
enum FinishStep {
    /// The flow already finished: answer its finished status again.
    AlreadyFinished,
    /// The flow already failed: answer its failure again, unchanged.
    AlreadyFailed {
        /// The fixed explanation the poll reads.
        reason: String,
    },
    /// The flow is still pending: this delivery admitted it and exchanges its
    /// code.
    Proceed(Box<PendingExchange>),
}

/// Finishes a sign-in a command line started on its own loopback redirect.
///
/// Only the account that started the flow finishes it, only a flow the command
/// line owns, only a flow still pending and young, only with the state token
/// the plan named, and only when the code arrived on the path the plan's
/// issuer-keyed redirect registered: the code is exchanged for the account
/// whose loopback receiver got it. RFC 9207's `iss` must match the plan
/// whenever it is present, and must be present when the authorization server's
/// metadata advertised that every authorization response carries it. The
/// answer is the one a poll reads.
///
/// Admitting the exchange marks the flow executing under the sign-ins lock;
/// the token request then runs outside it. When the exchange returns, the
/// delivery re-reads the status under the same lock: a newer sign-in that
/// replaced the flow while the token was in flight leaves the flow failed and
/// the token is discarded with nothing written, otherwise the commit and its
/// `Finished` status are one step under that lock.
///
/// A redelivered finish is idempotent: a flow that already finished answers
/// its finished status again (the reachability probe may run again) without
/// changing its status, the Vault, or the record, and a flow that already
/// failed keeps its failure. Only a pending flow exchanges a code.
async fn mcp_sign_in_finish(
    context: &CommandContext<'_>,
    account: &Account,
    sign_in: Id,
    code: String,
    state: String,
    path: Option<String>,
    iss: Option<String>,
) -> Result<Outcome, ApiError> {
    if code.is_empty() {
        return Err(ApiError::invalid_argument(
            "a command line sign-in needs the authorization code its receiver got",
        ));
    }
    // Consume the flow's state under the lock: the checks and the single use
    // are one decision. The token exchange itself must not hold the sign-ins.
    let decision = {
        let mut signins = context.signins.lock().await;
        sweep_sign_ins(&mut signins);
        let Some(pending) = signins.get_mut(&sign_in) else {
            return Err(ApiError::not_found("no such MCP sign-in"));
        };
        if pending.account != account.id {
            return Err(ApiError::not_found("no such MCP sign-in"));
        }
        if !pending.cli {
            return Err(ApiError::invalid_argument(
                "a browser sign-in finishes in the browser, not from the command line",
            ));
        }
        // A flow that already ended is answered with what it became. Its status
        // is terminal, so a retried command or a lost answer cannot turn a
        // finished sign-in failed or overwrite a failure's reason.
        match &pending.status {
            SignInStatus::Finished { .. } => FinishStep::AlreadyFinished,
            SignInStatus::Failed { reason } => FinishStep::AlreadyFailed {
                reason: reason.clone(),
            },
            // Another delivery already claimed the flow and is exchanging its
            // code: a second finish must not exchange the code again. The
            // claim is the flow's admission, so the refusal changes nothing.
            SignInStatus::Executing => {
                return Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE));
            }
            SignInStatus::Pending => {
                // A flow is usable only while it is pending and young: the
                // sweeper marks an expired one failed but keeps its state, so
                // the age decides here, before any code is exchanged or
                // recorded.
                if pending.created_at.elapsed() >= SIGN_IN_TTL {
                    pending.plan.state.clear();
                    pending.status = SignInStatus::Failed {
                        reason: SIGN_IN_EXPIRED.to_owned(),
                    };
                    FinishStep::AlreadyFailed {
                        reason: SIGN_IN_EXPIRED.to_owned(),
                    }
                } else if !callback_path_matches(&pending.plan.redirect_uri, path.as_deref()) {
                    // The plan's redirect is issuer-keyed, so a code that
                    // arrived on another issuer's path belongs to another
                    // flow: it is refused before the exchange and nothing
                    // changes. A receiver that names no path is refused too.
                    return Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE));
                } else {
                    let matches = !state.is_empty()
                        && !pending.plan.state.is_empty()
                        && pending.plan.state == state;
                    if !matches {
                        return Err(ApiError::invalid_argument(
                            "the state the authorization server returned is not this sign-in's",
                        ));
                    }
                    // An `iss` that names another authorization server would
                    // hand this flow's code to the wrong issuer, and an
                    // authorization server whose metadata advertised the
                    // parameter always names one.
                    if !accepts_response_issuer(&pending.plan, iss.as_deref()) {
                        pending.plan.state.clear();
                        pending.status = SignInStatus::Failed {
                            reason: SIGN_IN_INCOMPLETE.to_owned(),
                        };
                        return Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE));
                    }
                    // Admit the exchange: spending the state and marking the
                    // flow executing are one step under the lock, so a second
                    // code for this sign-in finds a mismatch and a newer start
                    // can still replace the flow while the token is in flight.
                    FinishStep::Proceed(Box::new(pending.begin_exchange(sign_in)))
                }
            }
        }
    };
    let pending = match decision {
        FinishStep::AlreadyFinished => {
            // Answer the same finished status the poll reads, touching nothing:
            // the status, the Vault, and the record stay as the finished flow
            // left them. Only the reachability probe is read again.
            return Ok(Outcome {
                committed: None,
                result: sign_in_status_result(context, account, sign_in).await?,
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        FinishStep::AlreadyFailed { reason } => return Err(ApiError::invalid_argument(reason)),
        FinishStep::Proceed(pending) => *pending,
    };
    let writes = SignInWrites {
        store: context.store,
        state: context.state,
        secrets: context.secrets,
        library: context.library,
    };
    match exchange_and_commit(context.oauth, context.signins, &pending, &code, writes).await {
        Err(_) => {
            // The authority's own words stay out of every answer: a client
            // reads one fixed sentence whatever the token endpoint said. A
            // newer start that replaced the flow keeps its terminal sentence.
            Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE))
        }
        Ok(SignInCommit::Committed { events }) => {
            let result = sign_in_status_result(context, account, sign_in).await?;
            Ok(Outcome {
                // The connection's event is not this command's: a sign-in
                // records under its own id, so the answer names no committed
                // cursor. The dispatch broadcasts the events for the open
                // clients to refresh from.
                committed: None,
                result,
                queued: Vec::new(),
                events,
            })
        }
        // The commit failed: the flow reads the fixed sentence and the record
        // did not change.
        Ok(SignInCommit::Failed { reason }) => Err(ApiError::invalid_argument(reason)),
        // A newer start replaced the flow while its token was in flight: the
        // token is discarded, nothing is written, and the replacement's
        // terminal status stays.
        Ok(SignInCommit::Discarded) => Err(ApiError::invalid_argument(SIGN_IN_INCOMPLETE)),
    }
}

/// Whether the path a command line's loopback receiver got is the one its
/// flow's redirect registered.
///
/// The plan's redirect URI is issuer-keyed (`/{issuer_key}/callback`), so a
/// code that came back on another issuer's path belongs to another flow and is
/// never exchanged. Only the path is compared: the receiver knows its own
/// origin, and a query the callback carried is not part of the redirect. A
/// missing or malformed path does not match.
fn callback_path_matches(redirect_uri: &str, received: Option<&str>) -> bool {
    let Some(received) = received else {
        return false;
    };
    // The receiver may pass along the query it received; only the path is the
    // redirect's to compare.
    let received = received.split(['?', '#']).next().unwrap_or_default();
    let Ok(redirect) = reqwest::Url::parse(redirect_uri) else {
        return false;
    };

    redirect.path() == received
}

/// Returns whether the account still administers the Space now.
///
/// A command that waited on a network read, or on the library lock, was admitted
/// by the role the account held when it arrived. The answer is the Admins' data,
/// so it asks again before the answer leaves: a role that another Admin changed
/// while the read was in flight does not keep the answer.
fn still_administers(context: &CommandContext<'_>, account: &Account) -> Result<bool, ApiError> {
    let state = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?;

    Ok(state
        .users
        .get(&account.id)
        // A Space records every account it admits, so a missing one is a
        // fixture account the record does not seed; it is decided by the role
        // the caller presented.
        .map_or(account.is_admin, |user| user.role.administers()))
}

/// Refuses an answer to an account that no longer administers the Space.
fn require_still_administers(
    context: &CommandContext<'_>,
    account: &Account,
    message: &str,
) -> Result<(), ApiError> {
    if !still_administers(context, account)? {
        return Err(ApiError::forbidden(message));
    }

    Ok(())
}

/// The `cleanup` field of an answer whose cleanup did not finish.
fn cleanup_warning(failures: &[String]) -> String {
    format!("incomplete: {}", failures.join("; "))
}

/// The `cleanup` field of an answer whose retried command finished the cleanup.
const CLEANUP_FINISHED: &str = "finished";

/// Adds the cleanup a command still owes to its answer.
fn with_cleanup(mut result: Value, failures: &[String]) -> Value {
    if !failures.is_empty() {
        result["cleanup"] = json!(cleanup_warning(failures));
    }
    result
}

/// Says a recorded cleanup is still incomplete when the recorded answer already
/// said so; otherwise the recorded answer is the answer.
fn warned_replay(mut outcome: Outcome, failures: &[String]) -> Outcome {
    if !failures.is_empty() && outcome.result.get("cleanup").is_some() {
        outcome.result["cleanup"] = json!(cleanup_warning(failures));
    }
    outcome
}

/// Returns one grant in the form the Space stores and shows.
///
/// A grant names one absolute folder; the same rule reads a grant added, a
/// grant removed, and a whole list the owner sends. The CLI normalizes the raw
/// path where the owner typed it, so the value that crosses the wire keeps its
/// component names exactly (a last component may end in a space).
fn checked_grant(grant: &str) -> Result<String, ApiError> {
    neha::folder::normalize_recorded(grant).map_err(|error| match error {
        neha::folder::FolderError::Empty => ApiError::invalid_argument("a grant cannot be empty"),
        neha::folder::FolderError::Relative => {
            ApiError::invalid_argument("a grant must be an absolute folder path")
        }
        neha::folder::FolderError::ParentDir => {
            ApiError::invalid_argument("a grant cannot contain `..`")
        }
        neha::folder::FolderError::Nul => ApiError::invalid_argument("a grant cannot contain NUL"),
    })
}

/// Returns a Bot's grants in the one form a new grant is compared against.
///
/// A record written before the fold may hold another spelling of a folder, so
/// the list is normalized before an add or a remove looks a folder up. The
/// names themselves are kept exactly: trimming a last component that ends in a
/// space would compare — and record — another folder. A value that cannot be
/// normalized at all is left as recorded, so a write never silently drops it.
fn normalized_grants(grants: &[String]) -> Vec<String> {
    let mut grants: Vec<String> = grants
        .iter()
        .map(|grant| neha::folder::normalize_recorded(grant).unwrap_or_else(|_| grant.clone()))
        .collect();
    grants.sort();
    grants.dedup();
    grants
}

/// Returns a Bot's grants with one lasting grant added.
///
/// A folder no grant may carry is refused here, before the answer records
/// anything: a lasting answer that cannot widen access must not report that it
/// did.
fn grants_with(grants: &[String], folder: &str) -> Result<Vec<String>, ApiError> {
    let mut grants = normalized_grants(grants);
    let folder = checked_grant(folder)?;
    if !grants.contains(&folder) {
        grants.push(folder);
        grants.sort();
    }

    Ok(grants)
}

/// Refuses a command for a Bot the account may not use now.
fn can_use_bot_or_not_found(
    context: &CommandContext<'_>,
    bot: Id,
    account: Id,
) -> Result<(), ApiError> {
    let state = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?;
    state
        .can_use_bot(bot, account)
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("no such Bot"))
}

pub(crate) fn ensure_bot_token_live(
    state: &State,
    token: &crate::state::BotToken,
) -> Result<(), ApiError> {
    let live = state.bot_tokens.values().any(|live| {
        live.run == token.run
            && live.bot == token.bot
            && live.chat == token.chat
            && live.acting == token.acting
            && live.expires > std::time::Instant::now()
    });
    if live {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "the Bot's run token is no longer valid",
        ))
    }
}

/// Records a File a Bot's shell uploaded into its own Chat.
pub async fn bot_file_upload(
    store: &Store,
    state: &Mutex<State>,
    blobs: &Blobs,
    token: &crate::state::BotToken,
    chat: Id,
    upload: FileUpload,
) -> Result<Outcome, ApiError> {
    if chat != token.chat {
        return Err(ApiError::forbidden(
            "a Bot's run token is bound to its own Chat",
        ));
    }
    {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        ensure_bot_token_live(&state, token)?;
    }

    record_file(
        store,
        state,
        blobs,
        token.acting,
        Author::Bot(token.bot),
        chat,
        upload,
    )
    .await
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

/// Saves a Page version and, on creation, posts the Page Card.
///
/// The library lock is held by the caller across this read, the append, and
/// the projection, so two saves cannot claim one version number. The blob is
/// written before the record names it; an append that fails leaves only an
/// unreferenced, content-addressed blob.
pub async fn bot_page_save(
    store: &Store,
    state: &Mutex<State>,
    blobs: &Blobs,
    token: &crate::state::BotToken,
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
    let sha256 = blobs.put(&save.bytes).await?;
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
    let (page, version, title, message) = {
        let current = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        if current.groups.contains_key(&token.chat) {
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
                let view = current
                    .page(page)
                    .filter(|view| view.owner == token.acting && view.bot == token.bot)
                    .filter(|view| view.chat == token.chat)
                    .ok_or_else(|| ApiError::not_found("no such Page"))?;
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
            question: None,
            task: None,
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
    let appended = append(
        store,
        state,
        save.command,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        let outcome = recorded_outcome(store, save.command).await?;
        check_page_replay(&outcome.result, token)?;
        return Ok(outcome);
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Refuses a Page save replay that belongs to another Bot or Chat.
fn check_page_replay(result: &Value, token: &crate::state::BotToken) -> Result<(), ApiError> {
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
pub async fn bot_message(
    store: &Store,
    state: &Mutex<State>,
    token: &crate::state::BotToken,
    chat: Id,
    text: String,
    file: Option<Id>,
) -> Result<Outcome, ApiError> {
    if chat != token.chat {
        return Err(ApiError::forbidden(
            "a Bot's run token is bound to its own Chat",
        ));
    }
    {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        ensure_bot_token_live(&state, token)?;
    }
    let Some(file) = file else {
        return Err(ApiError::invalid_argument(
            "a Bot's run token may send only a File Message",
        ));
    };
    {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        state
            .file_of(chat, file)
            .ok_or_else(|| ApiError::not_found("no such File"))?;
    }
    let message = Id::new();
    let appended = append(
        store,
        state,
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
async fn pause_after_screen_check(bot: Id) {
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
/// Checks that a Model exists and its Provider is connected.
fn check_model_capability(state: &State, model: Id, missing: &str) -> Result<(), ApiError> {
    let view = state
        .models
        .get(&model)
        .ok_or_else(|| ApiError::invalid_argument(missing))?;
    if !state.providers.contains_key(&view.provider) {
        return Err(ApiError::invalid_argument("the Model has no Provider"));
    }
    if !view.tools {
        return Err(ApiError::invalid_argument(
            "the Model cannot call tools, so a Bot cannot use it",
        ));
    }

    Ok(())
}

/// Checks that a Model accepts a thinking level.
fn check_thinking_capability(model: &ModelView, level: ThinkingLevel) -> Result<(), ApiError> {
    if !model.thinks {
        return Err(ApiError::invalid_argument(
            "the Bot asks for thinking but its Model cannot think",
        ));
    }
    if !model.accepted_thinking().contains(&level) {
        return Err(ApiError::invalid_argument(
            "the Model does not support that thinking level",
        ));
    }

    Ok(())
}

/// Picks the closest level a Model accepts.
fn closest_thinking(model: &ModelView, wanted: ThinkingLevel) -> Option<ThinkingLevel> {
    model
        .accepted_thinking()
        .into_iter()
        .min_by_key(|level| i32::from(*level as u8).abs_diff(i32::from(wanted as u8)))
}

/// Uses the Space default when the Model accepts it, else the closest level.
fn selected_default_thinking(
    model: &ModelView,
    default: Option<ThinkingLevel>,
) -> Option<ThinkingLevel> {
    let wanted = default.unwrap_or(ThinkingLevel::Medium);
    Some(closest_thinking(model, wanted).unwrap_or(wanted))
}

pub(crate) fn message_bot(
    state: &Mutex<State>,
    chat: Id,
    owner: Id,
    file: Option<Id>,
) -> Result<BotView, ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    state
        .reads_chat(chat, owner)
        .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    let chat_view = state.chats.get(&chat).expect("checked above");
    if let Some(file) = file
        && state.file_of(chat, file).is_none()
    {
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

pub(crate) fn preflight_bot(
    state: &State,
    secrets: &Secrets,
    bot: BotView,
) -> Result<
    (
        BotView,
        ModelView,
        ProviderView,
        String,
        Option<ThinkingLevel>,
    ),
    ApiError,
> {
    let chose_a_model = bot.model.is_some();
    let model = match bot.model {
        Some(selected) => state.models.get(&selected).cloned().ok_or_else(|| {
            let message = match bot.model_name.as_deref() {
                Some(name) => format!(
                    "the Bot's Model \"{name}\" is no longer available; choose another Model"
                ),
                None => "the Bot's Model is no longer available; choose another Model".to_owned(),
            };
            ApiError::invalid_argument(message)
        })?,
        None => state.default_model().cloned().ok_or_else(|| {
            ApiError::invalid_argument(
                "the Space has no default Model; ask an Admin to connect a Provider",
            )
        })?,
    };
    let provider = state
        .providers
        .get(&model.provider)
        .cloned()
        .ok_or_else(|| {
            let message = if chose_a_model {
                "the Bot's Model has no Provider; choose another Model"
            } else {
                "the Space's default Model has no Provider; ask an Admin to connect a Provider"
            };
            ApiError::invalid_argument(message)
        })?;
    let api_key = secrets.provider_key(provider.id).map_err(|_| {
        ApiError::invalid_argument("the Provider key is missing; connect the Provider again")
    })?;
    if !model.tools {
        return Err(ApiError::invalid_argument(
            "the Bot's Model cannot call tools",
        ));
    }
    let thinking = match bot.thinking {
        Some(level) => {
            check_thinking_capability(&model, level)?;
            Some(level)
        }
        None if model.thinks => selected_default_thinking(&model, state.default_thinking),
        None => None,
    };

    Ok((bot, model, provider, api_key, thinking))
}

fn provider_protocol(provider: &ProviderView) -> Result<ProviderProtocol, ApiError> {
    serde_json::from_value(serde_json::Value::String(provider.protocol.clone()))
        .map_err(|_| ApiError::internal("the Provider records an unknown protocol"))
}

fn read(
    state: &Mutex<State>,
    read: impl FnOnce(&State) -> Result<Value, ApiError>,
) -> Result<Outcome, ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    let result = read(&state)?;

    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

pub(crate) async fn existing(
    store: &Store,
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
    store: &Store,
    command_id: Id,
    record: CommandRecord,
) -> Result<Outcome, ApiError> {
    let result = match record.result {
        Some(result) if !is_unsettled(&result) => result,
        Some(_) => await_completion(store, command_id).await?,
        None => await_completion(store, command_id).await?,
    };

    Ok(Outcome {
        committed: Some(record.last_seq),
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Returns a recorded command's outcome, but only to the User who ran it.
async fn replay_owned(
    store: &Store,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(record) = existing(store, command_id, fingerprint).await? else {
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
    Ok(Some(existing_outcome(store, command_id, record).await?))
}

pub(crate) async fn recorded_outcome(store: &Store, command_id: Id) -> Result<Outcome, ApiError> {
    let record = store
        .command(command_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::internal("the recorded command vanished"))?;
    existing_outcome(store, command_id, record).await
}

async fn await_completion(store: &Store, command_id: Id) -> Result<Value, ApiError> {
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

/// Keys a sensitive command's fingerprint to its caller and command id.
///
/// The stored command table must never confirm a guessed password or Vault
/// value offline. The exact bytes are part of the replay contract: command
/// id, caller id, then the serialized command, separated by colons.
fn bound_fingerprint(
    secrets: &Secrets,
    domain: &str,
    command_id: Id,
    caller: Id,
    command: &CommandCall,
) -> Result<String, ApiError> {
    let mut payload = command_id.to_string().into_bytes();
    payload.push(b':');
    payload.extend_from_slice(caller.to_string().as_bytes());
    payload.push(b':');
    payload.extend_from_slice(
        &serde_json::to_vec(command).map_err(|_| ApiError::internal("bad command"))?,
    );
    Ok(secrets.command_fingerprint(domain, &payload))
}

fn fingerprint(command: &CommandCall) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(command).map_err(|_| ApiError::internal("bad command"))?;
    let digest = Sha256::digest(&bytes);

    Ok(format!("v1:{}", BASE64_URL_SAFE_NO_PAD.encode(digest)))
}

pub(crate) fn json_error(error: serde_json::Error) -> ApiError {
    ApiError::internal(error.to_string())
}

#[cfg(test)]
mod fixtures;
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
async fn pause_release_before_resume(computer: Id) {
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
async fn pause_withdraw_before_answer(computer: Id) {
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
    crate::runs::pause_wait_before_record_for_test(bot)
}

/// Installs a pause after a recovered final answer is planned and before its
/// gated end is written; returns (reached, release).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_recovered_final_for_test(bot: Id) -> WaitPause {
    crate::runs::pause_recovered_final_for_test(bot)
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    #[test]
    fn a_group_history_labels_other_authors_as_data() {
        use crate::state::{ChatStatus, MessageView, State};
        #[cfg(test)]
        use neha::record::Author;
        use neha::seq::Seq;
        use neha::time::Timestamp;

        let message = |chat: Id, author: Author, at: Timestamp, seq: Seq, text: &str| MessageView {
            id: Id::new(),
            chat,
            author,
            acting: None,
            text: text.to_owned(),
            file: None,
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
        };
        let group = Id::new();
        let actor = Id::new();
        let other_user = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let mut state = State::default();
        state.groups.insert(
            group,
            crate::state::GroupView {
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
            },
        );
        let acting = message(
            group,
            Author::User(actor),
            Timestamp::UNIX_EPOCH,
            Seq::ZERO,
            "do the work",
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
        use crate::state::{ChatStatus, MessageView, State};
        #[cfg(test)]
        use neha::record::Author;
        use neha::seq::Seq;
        use neha::time::Timestamp;

        let message = |chat: Id, author: Author, at: Timestamp, seq: Seq, text: &str| MessageView {
            id: Id::new(),
            chat,
            author,
            acting: None,
            text: text.to_owned(),
            file: None,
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
        };
        let group = Id::new();
        let actor = Id::new();
        let source = Id::new();
        let target = Id::new();
        let mut state = State::default();
        state.groups.insert(
            group,
            crate::state::GroupView {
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
        state.messages.push(handoff.clone());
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

        let group = Id::new();
        let bot = Id::new();
        let acting = Id::new();
        let root = Id::new();
        let other = Id::new();
        let message = |id: Id, text: &str, thread: Id, seq: i64| crate::state::MessageView {
            id,
            chat: group,
            author: Author::User(acting),
            acting: Some(acting),
            text: text.to_owned(),
            file: None,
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
        };
        let root_message = message(root, "root one", root, 1);
        let reply = message(Id::new(), "reply one", root, 2);
        let other_message = message(other, "root two", other, 3);
        let other_reply = message(Id::new(), "reply two", other, 4);
        let mut state = State::default();
        state.groups.insert(
            group,
            crate::state::GroupView {
                id: group,
                owner: acting,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: None,
                status: crate::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
            },
        );
        let reply_id = reply.id;
        state.messages = vec![root_message, reply, other_message, other_reply];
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
    fn a_group_prompt_keeps_the_bots_job_and_group_memory_without_private_memory() {
        use std::sync::Mutex;

        use crate::state::{ChatStatus, MemoryView, State};
        use crate::store::Projection;
        use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
        use neha::record::{Event, KIND_VERSION};
        use neha::seq::Seq;
        use neha::time::Timestamp;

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
            crate::state::GroupView {
                id: group,
                owner,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: vec![
                    crate::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: member },
                        added_by: None,
                        role: neha::record::GroupRole::Read,
                        subscription: None,
                    },
                    crate::state::GroupMemberView {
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
            seq: Seq::from_i64(seq).unwrap(),
            superseded: false,
            superseded_by: None,
        };
        state.memories = vec![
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
        ];
        let listed: serde_json::Value = serde_json::from_str(&crate::memory::list_memories_output(
            &state, bot, member, group, owner,
        ))
        .unwrap();
        let texts = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["text"].as_str())
            .collect::<Vec<_>>();
        assert!(texts.contains(&"be careful"));
        assert!(texts.contains(&"shared note"));
        assert!(!texts.contains(&"private"));
        assert!(!texts.contains(&"extra owner rule"));
        assert!(!texts.contains(&"owner note"));
        let prompt = crate::runs::memory_prompt_for(&Mutex::new(state), bot, group, member);
        assert_eq!(prompt.job.as_deref(), Some("be careful"));
        assert!(prompt.notes.iter().any(|note| note == "shared note"));
        assert!(!prompt.rules.iter().any(|rule| rule == "private"));
        assert!(!prompt.rules.iter().any(|rule| rule == "extra owner rule"));
        assert!(!prompt.notes.iter().any(|note| note == "owner note"));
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
    use crate::server::ApiError;
    use crate::state::ActionView;
    use crate::store::Store;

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

        /// Adds the Vault values the wrapped actions carry.
        pub fn with_vault_values(mut self, values: Vec<String>) -> Self {
            self.vault_values = values;
            self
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
                    super::Scrubbed {
                        token: self.secret.as_deref(),
                        values: &self.vault_values,
                    },
                )
            }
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
        store: &Store,
        run: Id,
        resume: &mut Option<neha_loop::Resume>,
    ) -> Result<(), ApiError> {
        super::load_resume_continuation(store, run, resume).await
    }

    /// Verifies one action that started before the Space stopped.
    pub async fn verify_recovered_action<R: neha_computer::ComputerRuntime>(
        runtime: &R,
        action: &ActionView,
    ) -> Result<(String, Option<String>), String> {
        super::verify_recovered_action(runtime, action).await
    }
}
