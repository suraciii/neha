//! The Bot Run engine: the queue, execution, recording, and recovery of Runs.
//!
//! A Run is one persistent `(Bot, Conversation, Acting User)` execution. The
//! record is the queue: [`queue`] owns the per-Bot pump, `lifecycle` owns the
//! queue-side start and failure writes, `execute` owns the Model loop's
//! request lifecycle, `journal` records each step and tool answer, and
//! `prompt`, `action`, `recovery`, and `canvas` build what the Model
//! reads and answers. `redaction`, `drafts`, `naming`, `ssh_plan`, and
//! `management_call` hold the pure rules the Run engine and the delivery layer
//! share. The command surface supplies its Computer runtime and reasoning
//! redaction through narrow traits.

mod action;
#[cfg(feature = "test-support")]
pub use action::pause_thread_list_after_sql_for_test;
#[cfg(any(test, feature = "test-support"))]
pub use action::{
    HistoryScope, THREAD_PREVIEW_BYTES_FOR_TEST, answer, chat_closed_refusal_for_test,
    group_refusal_for_test, recheck_call,
};
pub use action::{MAX_ANSWER_BYTES, page_reference};
pub use auto_review::{
    grounded_web_hosts, grounded_web_hosts_for_log, grounded_web_hosts_with_owner_words,
};
pub mod admission;
pub mod auto_review;
pub mod canvas;
pub mod context_breakdown;
pub mod conversation;
pub mod drafts;
mod execute;
pub mod journal;
mod lifecycle;
pub mod management_call;
pub mod model;
pub mod naming;
pub mod process_wake;
mod prompt;
pub mod queue;
pub use queue::*;
pub mod recall;
mod recovery;
pub mod redaction;
pub mod ssh_plan;

pub use execute::{OfferedTools, ScreenOffer, UnavailableMcp};

pub use model::{check_thinking_capability, provider_protocol, selected_default_thinking};

pub use execute::Finished;
pub use execute::{
    RunActionRuntime, RunExecution, bot_environment, cache_key_for_run, compact_history,
    execute_run, finish_completion, finish_recovered_final, load_resume_continuation,
    replay_pictures, restore_loaded_tools, run_access, screens_offered,
};
#[cfg(any(test, feature = "test-support"))]
pub use execute::{
    browsers_offered_in, record_recovered_action, recorded_pictures, screens_offered_in,
    unrecoverable_action_reply,
};
#[cfg(any(test, feature = "test-support"))]
pub use execute::{
    pause_recovered_final, pause_recovered_final_for_test, pause_wait_before_record_for_test,
    verify_recovered_action,
};
#[cfg(any(test, feature = "test-support"))]
pub use journal::FlushedNote;
#[cfg(feature = "test-support")]
pub use journal::memory_pause;
#[cfg(any(test, feature = "test-support"))]
pub use journal::mid_run_cut;
pub use journal::{
    COMPACTION_MCP_CARRY_MAX_BYTES, LOADED_MCP_TOOLS_TAG, TOOL_AVAILABILITY_UPDATE_TAG,
    TOOL_UPDATE_MAX_BYTES, TOOL_WINDOW_CACHE_CAPACITY, ToolWindowCache, ToolWindowKey,
    ToolWindowOutcome, ToolWindowSnapshot, WINDOW_BUILTIN_TOOL_LIMIT,
    append_carried_mcp_definitions_to_message, attach_tool_availability_updates,
    collect_recent_deferred_mcp_names, mcp_tool_schema_signature, reconcile_tool_window,
    render_carried_mcp_definitions, restore_window_builtin_tools, tool_window_fingerprint,
    validate_mcp_gateway_arguments,
};
pub use journal::{
    COMPUTER_MCP_DISCOVERY_BUDGET, COMPUTER_MCP_STARTUP_BUDGET, PendingComputerMcp,
    computer_mcp_exposed_tools,
};
pub use journal::{
    CallIndex, Compactor, InstructionState, McpCatalog, PromptParts, ReasoningRedactor, RunLog,
    RunRecorder, TrustedMcp, budget_limits, check_mcp_url_for_log, exceeded_budget,
    resolve_subagent_automation_derived, subagent_is_automation_derived, wall_clock_final_margin,
};
pub use journal::{ComputerMcpSource, ExposedMcpTool};
#[cfg(any(test, feature = "test-support"))]
pub use journal::{
    MAX_TOOL_NAME_BYTES, deliveries_in_thread, mcp_call_identity_matches, plan_credential_request,
};
pub use journal::{finish_run, finish_run_with_code, finish_stopped_run};
#[cfg(any(test, feature = "test-support"))]
pub use lifecycle::fail_queued_run;
#[cfg(any(test, feature = "test-support"))]
pub use lifecycle::resumed_access;
pub use lifecycle::{ContinuePlan, PendingRun, RecoveryPlan, StartRunOutcome};
pub use lifecycle::{
    fail_resume, fail_run, fail_run_locked, fail_run_with_code, known_usage, quota_refusal_text,
    resume_pending_with_billing, run_is_active, start_run,
};
pub use prompt::PrerequisiteEvidence;
#[cfg(any(test, feature = "test-support"))]
pub use prompt::delivery_text;
pub use prompt::guide_visible;
pub use prompt::load_prerequisite_evidence;
pub use prompt::memory_prompt_for_entries;
pub use prompt::prompt_for_with_previews_and_memories;
pub use prompt::prompt_for_with_previews_and_memories_and_capabilities;
pub use prompt::retain_channel_plain_text_tools;
pub use prompt::run_tools_and_skills;
pub use prompt::run_tools_and_skills_with_budget;
pub use prompt::screen_tools_visible;
pub use prompt::snapshot_message_text;
pub use prompt::task_status_visible_for_run;
pub use prompt::{
    HistoryCursor, HistoryMemoryWindow, INTERRUPTED_HANDOFF_PREFIX, InterruptedRunContext,
    MAX_REFERENCED_THREADS, STOPPED_RUN_MESSAGE_NOTE, append_background_processes,
    append_current_progress, append_hosted_computer_availability, append_interrupted_handoff,
    append_referenced_threads_note, append_task_context, apply_interrupted_context,
    attach_recalled_history_hints, attach_window_memories, build_history_from_snapshot,
    format_current_progress, format_task_context, history_cursors_from_snapshot,
    history_memory_window, history_messages_from_snapshot, load_background_processes,
    load_current_progress, load_history_snapshot, load_interrupted_context,
    load_referenced_threads_note, load_task_context, subagent_history_from_snapshot,
};
pub use prompt::{
    HostedComputerAvailability, PromptCapabilities, WebSearchUnavailable, prompt_capabilities,
};
pub use prompt::{
    PRIOR_REDACTED_ACTION_NOTE, PRIOR_UNKNOWN_ACTION_NOTE, PriorRunToolTrace,
    attach_span_prior_traces, inherit_run_taint, insert_prior_tool_traces,
    load_post_run_tool_traces, load_prior_tool_traces, prior_trace_anchor_seq, prior_trace_taint,
};
pub use prompt::{
    apply_container_tool_policy, apply_multi_computer_tool_policy, apply_run_tool_policy,
    apply_subagent_tool_policy,
};
#[cfg(any(test, feature = "test-support"))]
pub use prompt::{
    build_history, compaction_span, compaction_span_from_snapshot, history_messages,
    history_messages_for_run, model_message, prompt_for, system_prompt,
    system_prompt_with_memories,
};
#[cfg(any(test, feature = "test-support"))]
pub use recovery::{
    REPLAYED_MEMORY_RESULT, allows_silent, append_replay, append_replay_with, is_memory_call,
    is_plan_call, recorded_call_result, recorded_call_result_with, recorded_model_name,
};
pub use recovery::{
    RESTART_SKIPPED_CALL_TEXT, RESTART_UNKNOWN_TIER1_MARKER, RESTART_UNKNOWN_TIER2_MARKER,
    RecoveryInput, RestartStepClosure, a_write_can_be_verified, is_restart_recovered_unknown,
    plan_restart_step_closure, prepare_recovery_snapshot,
    prepare_recovery_snapshot_with_memory_cutoff, prepare_resume as plan_resume,
    prepare_resume_with as plan_resume_with, restart_recovered_counts,
    restart_unknown_tier1_output, restart_unknown_tier2_output,
};
#[cfg(any(test, feature = "test-support"))]
pub use recovery::{
    prepare_recovery as plan_recovery, prepare_recovery_with as plan_recovery_with,
};
