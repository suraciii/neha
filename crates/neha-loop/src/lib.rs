//! The built-in Bot loop.
//!
//! The loop speaks one provider-neutral Model vocabulary, runs every
//! requested action through a [`neha::computer::ComputerRuntime`] once the
//! Space approves it, and writes its replies, steps and actions through a
//! [`run::Recorder`]. A run that waits for an approval ends and resumes from
//! the record. The Space supplies the Model adapter, the approvals, and the
//! record implementation.

pub mod model;
pub mod run;
pub mod silent;
pub mod tools;

pub use model::{
    Continuation, Message, Model, ModelFailure, ModelReply, ModelRequest, Role, ToolCall, ToolSpec,
};
pub use run::{
    Authorization, BudgetExceeded, BudgetKind, BudgetPressure, Compaction, CompactionMode,
    Decision, Delivery, Dispatched, KEPT_TOOL_RESULTS, LoadedTools, LongRunCheckpoint, LoopError,
    McpIdentity, QuestionAnswer, RecordedCall, Recorder, Resume, RunOutcome, RunRequest, Runtime,
    ScriptIdentity, Steer, VaultAnswer, Waiting, WaitingApproval, WaitingCredential,
    WaitingQuestion, WebSearchStepPlan, Yield, call_id, chars_of, context_threshold,
    estimate_tokens, estimate_tokens_with_system, input_budget, message_chars, prune_for_budget,
    retain_tokens, run, soft_line_threshold, wire_max_output,
};
pub use tools::{
    BrowserBatch, BrowserStep, ScreenBatch, ScreenStep, SpaceCall, SpaceManagementCall,
};
