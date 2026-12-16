//! The Bot Run engine: the queue, execution, recording, and recovery of Runs.
//!
//! A Run is one persistent `(Bot, Conversation, Acting User)` execution. The
//! record is the queue: [`queue`] owns the per-Bot pump, `lifecycle` owns the
//! queue-side start and failure writes, `execute` owns the Model loop's
//! request lifecycle, `journal` records each step and tool answer, and
//! `prompt`, `action`, `recovery`, and `canvas` build what the Model
//! reads and answers. `redaction`, `drafts`, `naming`, `ssh_plan`, and
//! `management_call` hold the pure rules the Run engine and the delivery layer
//! share. The command surface supplies its MCP capabilities, recovery planner,
//! and Computer runtime through narrow traits.

mod action;
pub(crate) use action::{MAX_ANSWER_BYTES, page_reference};
pub(crate) mod admission;
pub(crate) mod auto_review;
pub(crate) mod canvas;
pub(crate) mod drafts;
mod execute;
pub(crate) mod journal;
mod lifecycle;
pub(crate) mod management_call;
pub(crate) mod model;
pub(crate) mod naming;
pub(crate) mod process_wake;
mod prompt;
pub(crate) mod queue;
pub(crate) use queue::*;
mod recovery;
pub(crate) mod redaction;
pub(crate) mod ssh_plan;

pub(crate) use execute::{McpDiscoveryFailure, ScreenOffer, UnavailableMcp, discover_server_tools};

pub(crate) use model::{check_thinking_capability, provider_protocol, selected_default_thinking};

pub(crate) use execute::Finished;
pub(crate) use execute::{
    ActionScrubber, McpCredentialFuture, OfferedTools, RunActionRuntime, RunExecution,
    RunMcpCapabilities, RunRecoveryPlanner, RunRuntime, StdioSpecFuture, bot_environment,
    cache_key_for_run, compact_history, discover_tools, execute_run, finish_completion,
    finish_recovered_final, load_resume_continuation, maybe_settle_legacy_command,
    mcp_tool_fits_run, replay_pictures, restore_loaded_tools, run_access, screens_offered,
    server_secret_set, ssh_runtime,
};
#[cfg(test)]
pub(crate) use execute::{
    MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES, declaration_carries, mcp_declaration_fits,
    record_recovered_action, recorded_pictures, screens_offered_in, unrecoverable_action_reply,
};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use execute::{
    pause_recovered_final, pause_recovered_final_for_test, pause_wait_before_record_for_test,
    verify_recovered_action,
};
#[cfg(test)]
pub(crate) use journal::ExposedMcpTool;
#[cfg(test)]
pub(crate) use journal::FlushedNote;
pub(crate) use journal::finish_run;
#[cfg(feature = "test-support")]
pub(crate) use journal::memory_pause;
#[cfg(test)]
pub(crate) use journal::mid_run_cut;
pub(crate) use journal::{
    CallIndex, Compactor, InstructionState, McpCatalog, PromptParts, ReasoningRedactor, RunLog,
    RunRecorder, TrustedMcp, exceeded_budget,
};
#[cfg(test)]
pub(crate) use journal::{
    MAX_TOOL_NAME_BYTES, deliveries_in_thread, mcp_call_identity_matches, plan_credential_request,
};
#[cfg(test)]
pub(crate) use lifecycle::fail_queued_run;
#[cfg(test)]
pub(crate) use lifecycle::resumed_access;
pub(crate) use lifecycle::{ContinuePlan, PendingRun, RecoveryPlan};
pub(crate) use lifecycle::{
    fail_resume, fail_run, fail_run_locked, known_usage, quota_refusal_text,
    resume_pending_with_billing, run_is_active,
};
pub(crate) use prompt::PrerequisiteEvidence;
#[cfg(test)]
pub(crate) use prompt::delivery_text;
pub(crate) use prompt::guide_visible;
pub(crate) use prompt::load_prerequisite_evidence;
pub(crate) use prompt::snapshot_message_text;
pub(crate) use prompt::{
    HistoryCursor, build_history_from_snapshot, history_cursors_from_snapshot,
    history_messages_from_snapshot, load_history_snapshot, subagent_history_from_snapshot,
};
#[cfg(test)]
pub(crate) use prompt::{
    build_history, compaction_span, compaction_span_from_snapshot, history_messages,
    history_messages_for_run, memory_prompt, memory_prompt_for, model_message, prompt_for,
    system_prompt,
};
#[cfg(test)]
pub(crate) use recovery::prepare_recovery as plan_recovery;
#[cfg(test)]
pub(crate) use recovery::{
    REPLAYED_MEMORY_RESULT, a_write_can_be_verified, allows_silent, append_replay, is_memory_call,
    is_plan_call, recorded_model_name,
};
pub(crate) use recovery::{
    RecordedToolNames, RecoveryInput, prepare_recovery_snapshot, prepare_resume as plan_resume,
};
