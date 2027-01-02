//! Records one Run's steps, actions, approvals, and tool answers.
//!
//! The recorder owns the write timing around the Model loop: approval and Rule
//! decisions, action start and result events, Cards, Memory, Vault, and Question
//! answers. The Model execution loop and queue-side lifecycle stay outside it.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunFinished};

use crate::runtime::SharedRuntime;

mod answers;
mod approval;
mod approval_card;
mod call_approval;
mod compaction;
mod guards;
mod handoff;
mod log;
mod management;
mod mcp;
mod mcp_discovery;
mod mcp_url;
mod pause;
mod preflight;
mod recorder;
mod replay;
mod review;
mod state;
mod subagents;
mod tool_window;
mod vault;

pub use answers::approval_summary;
pub use answers::{
    CredentialRequest, ManagementCard, ManagementGate, ManagementReview, QueuedSubagent,
    created_bot_from_output, created_bots_in_run, management_approval, management_gate,
    new_bot_initial_instructions, plan_credential_request, plan_credential_request_with_pending,
    snapshot_subagent_latest_run, snapshot_subagent_list_answer, subagent_latest_run,
    target_computer_executes_without_asking,
};
#[doc(hidden)]
pub use approval::{
    ApprovalCard, ApprovalPlan, LOCAL_OWNER_ONLY_REFUSAL, explicit_ask_rule_matches,
    minimal_prompts_may_skip, plan_approval_async, plan_approval_bound,
};
pub use approval_card::ReasoningRedactor;
#[cfg(any(test, feature = "test-support"))]
pub use compaction::snapshot_bot_replied_since;
pub use compaction::{
    Compactor, FlushedNote, PreparedCompaction, append_compacted_references, mid_run_cut,
    summary_message, summary_up_to_at,
};
pub(crate) use compaction::{SummaryOutcome, compaction_reply_anchor};
pub use guards::{
    bound_ssh_decision_holds, budget_limits, draining_refusal, exceeded_budget,
    resolve_subagent_automation_derived, subagent_is_automation_derived, wall_clock_final_margin,
};
pub use handoff::{HANDOFF_NOTE, group_bot_members, resolve_handoff_target};
pub use log::RunLog;
pub(crate) use log::plan_flushed_note;
pub use mcp::{
    COMPUTER_MCP_DISCOVERY_BUDGET, COMPUTER_MCP_STARTUP_BUDGET, ComputerMcpSource, ExposedMcpTool,
    LOAD_DEFINITIONS_MAX_BYTES, MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES, McpCatalog,
    NEHA_CHAT_GROUP_SUMMARY, NEHA_GROUP_SUMMARY, PendingComputerMcp, ToolCatalog,
    computer_mcp_exposed_tools, mcp_call_identity_matches, validate_mcp_gateway_arguments,
};
pub use mcp_url::check_mcp_url_for_log;
#[cfg(feature = "test-support")]
pub use pause::{memory_pause, replay_pause, subagent_pause};
pub use preflight::PAYMENT_CARD_HTTP_REFUSAL;
pub use recorder::{DEFAULT_STEER_PREEMPT_DEBOUNCE, RunRecorder, deliveries_in_thread};
pub use state::{ActionIdentity, CallIndex, InstructionState, TrustedMcp};
pub use subagents::{subagent_id, subagent_run_id};
pub use tool_window::{
    COMPACTION_MCP_CARRY_MAX_BYTES, LOADED_MCP_TOOLS_TAG, TOOL_AVAILABILITY_UPDATE_TAG,
    TOOL_UPDATE_MAX_BYTES, TOOL_WINDOW_CACHE_CAPACITY, ToolWindowCache, ToolWindowKey,
    ToolWindowOutcome, ToolWindowSnapshot, WINDOW_BUILTIN_TOOL_LIMIT,
    append_carried_mcp_definitions_to_message, attach_tool_availability_updates,
    collect_recent_deferred_mcp_names, mcp_tool_schema_signature, reconcile_tool_window,
    render_carried_mcp_definitions, restore_window_builtin_tools, tool_window_fingerprint,
};

/// The longest name a Model's tool may take.
pub const MAX_TOOL_NAME_BYTES: usize = 64;

/// Builds the one terminal event every finished Run records.
///
/// Every producer of [`EventKind::RunFinished`] goes through this function so
/// the wire shape, the acting User, and the Bot author stay in one place.
#[allow(clippy::too_many_arguments)]
pub fn finish_run(
    bot: Id,
    acting: Id,
    run: Id,
    status: neha_record::state::RunStatus,
    reply: Option<Id>,
    usage: neha::usage::Usage,
    error: Option<String>,
    tainted: Option<bool>,
    external_taint: Option<bool>,
    subagents_pending: bool,
) -> EventDraft {
    finish_run_with_code(
        bot,
        acting,
        run,
        status,
        reply,
        usage,
        error,
        None,
        tainted,
        external_taint,
        subagents_pending,
    )
}

/// Builds the one terminal event every finished Run records, naming the
/// stable failure class a client can localize.
#[allow(clippy::too_many_arguments)]
pub fn finish_run_with_code(
    bot: Id,
    acting: Id,
    run: Id,
    status: neha_record::state::RunStatus,
    reply: Option<Id>,
    usage: neha::usage::Usage,
    error: Option<String>,
    error_code: Option<neha::model::RunFailureCode>,
    tainted: Option<bool>,
    external_taint: Option<bool>,
    subagents_pending: bool,
) -> EventDraft {
    let data = RunFinished {
        run,
        status,
        reply,
        usage: Some(usage),
        error,
        error_code: error_code.map(|code| code.as_str().to_owned()),
        stop_cause: None,
        tainted,
        // Every Run this version ends records its external level explicitly.
        // A caller with no better answer passes `None`, which is stored as
        // external so a later reader fails closed instead of guessing clean.
        external_taint: Some(external_taint.unwrap_or(true)),
        subagents_pending,
    };
    EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        serde_json::to_value(data).expect("RunFinished serializes"),
    )
    .acting(acting)
}

/// Builds the terminal event for a Run stopped before it answered or failed.
///
/// Only the User's own Stop passes [`neha::record::RunStopCause::UserStop`]; a queue yield,
/// claim cascade, or deletion passes `None` and is not a User Stop.
#[allow(clippy::too_many_arguments)]
pub fn finish_stopped_run(
    bot: Id,
    acting: Id,
    run: Id,
    usage: neha::usage::Usage,
    tainted: Option<bool>,
    external_taint: Option<bool>,
    subagents_pending: bool,
    stop_cause: Option<neha::record::RunStopCause>,
) -> EventDraft {
    let data = RunFinished {
        run,
        status: neha_record::state::RunStatus::Cancelled,
        reply: None,
        usage: Some(usage),
        error: None,
        error_code: None,
        stop_cause,
        tainted,
        external_taint: Some(external_taint.unwrap_or(true)),
        subagents_pending,
    };
    EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        serde_json::to_value(data).expect("RunFinished serializes"),
    )
    .at_version(if stop_cause.is_some() { 2 } else { 1 })
    .acting(acting)
}

/// The pieces of one run's prompt that a silent note turn can change.
#[derive(Clone)]
pub struct PromptParts {
    pub bot_name: String,
    pub bot: Id,
    pub chat: Id,
    pub run: Id,
    pub acting: Id,
    pub skills: String,
    /// Enabled servers this Run's discovery could not read.
    pub unavailable_mcps: Vec<crate::run::UnavailableMcp>,
    /// Preloaded evidence for completed prerequisite Board Tasks.
    pub prerequisite_evidence: HashMap<Id, super::prompt::PrerequisiteEvidence>,
    /// Model and tool capabilities that shape the static prompt sections.
    pub capabilities: super::prompt::PromptCapabilities,
    /// Process-local prompt consumption and credential state.
    pub runtime: SharedRuntime,
}

#[cfg(test)]
mod tests;
