//! The built-in Bot loop.
//!
//! A run repeats one step at a time: call the Model, record the reply, run
//! every tool call the step requested, record each one before and after it
//! runs, and feed the results back. A tool call runs on the Computer. The
//! Space approves each action before it starts; a run whose action must wait
//! ends with [`RunOutcome::Waiting`] and resumes from the record. A Bot asks
//! the acting User for a credential through a Vault tool; that run waits for
//! the User's answer and resumes the same way.
//! The loop also stops when the Bot stands aside: a User holds its screen, or
//! a served call asked the User to take control. That run records no start for
//! the action it stood before, ends with [`RunOutcome::StandingAside`], and
//! resumes the same step from the record.
//! The loop stops with a final Message, a failure, or a User's stop.

use std::future::Future;
use std::time::Duration;

use neha::computer::{ActionResult, ActionStatus, ComputerRuntime, Picture, ToolOutput};
use neha::id::Id;
use neha::usage::Usage;
use serde_json::Value;
use thiserror::Error;

use crate::model::{
    Continuation, Message, Model, NativeWebSearchSpec, ReasoningCapture, RunFailureCode, ToolSpec,
    WebActivityRecord,
};
use crate::tools::{self, SpaceCall};

mod calls;
mod projection;
mod request;
mod resume;

pub use calls::call_id;
use calls::{StepCall, recorded_tool_offered, refuses_before_observation, screen_input};
use projection::Anchor;
pub use projection::{
    KEPT_TOOL_RESULTS, chars_of, context_threshold, estimate_tokens, estimate_tokens_with_system,
    input_budget, message_chars, prune_for_budget, retain_tokens, soft_line_threshold,
    wire_max_output,
};
#[cfg(test)]
use request::final_reply;
use request::{
    RequestConfig, RequestState, RequestStep, budget_outcome, repeated_failure_breaker_hint,
    repeated_failure_hint, repeated_failure_stop_reply, repeated_success_breaker_hint,
    repeated_success_hint, repeated_success_stop_reply, request_step,
};
use resume::{PreparedStep, prepare_resume};

/// Rebuilds the Messages one resumed step sends without running it.
///
/// A resumed Run expects the trailing `resume.from` Messages to be exactly
/// the results of the calls before `from`: this projection replaces them with
/// the Assistant turn that requested every call and puts those results back
/// after it. Hosts can use it to verify a rebuilt history respects that
/// contract before sending it to a Provider.
pub fn prepare_resumed_messages(
    resume: Resume,
    offered: &[ToolSpec],
    messages: &mut Vec<Message>,
) -> Result<(), LoopError> {
    prepare_resume(resume, offered, messages).map(|_| ())
}

/// What the Model reads for a call the run did not execute because a User
/// held the screen when it was about to run.
///
/// The call belonged to the reply the Model made before the handoff; the User
/// changed the screen while holding it, so the run observes again and decides
/// anew instead of acting on what the old reply assumed.
const HANDOFF_SKIPPED: &str = "The screen was handed to the User before this action ran, so it did not run. \
     Take a fresh screenshot before you decide again.";

/// What the Model reads when it asks for input before the run observed the
/// screen a User gave back.
const HANDOFF_INPUT_REFUSED: &str = "The screen was handed to the User, so this input action did not run. \
     Take a screenshot first, then decide again.";

/// How a long-run step checkpoint frames its reminder when a single Run
/// reaches a consecutive step milestone without returning a final reply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LongRunCheckpoint {
    /// Interactive User-facing Run: suggests a progress update or background
    /// delegation when `process_start` is offered.
    #[default]
    Interactive,
    /// Autonomous Run (such as an Automation) where background delegation
    /// should not be suggested even if `process_start` is offered.
    NoBackground,
    /// Subagent Run reporting back to a parent Bot rather than a User.
    Subagent,
}

/// What one run needs to start.
pub struct RunRequest {
    /// The system instruction.
    pub system: String,
    /// Where the static prefix of the system instruction ends, in bytes, when
    /// the caller knows it.
    pub static_system_bytes: Option<usize>,
    /// The history ends with the results of the calls [`Resume::from`] covers.
    pub history: Vec<Message>,
    /// The largest Model reply in tokens, also used as the internal output
    /// reserve when projecting and compacting context.
    pub max_output: u32,
    /// Whether `max_output` came from an authoritative source and should be
    /// enforced on the wire. When `false`, protocols with an optional output
    /// limit omit it so unknown Models keep their native ceiling.
    pub max_output_stated: bool,
    /// The Model's context window in tokens; zero means unknown, so the run
    /// neither prunes the projection nor compacts the conversation.
    pub context_window: u32,
    /// How much thought the Model should give each reply.
    pub thinking: Option<neha::surface::ThinkingLevel>,
    /// Provider-native state from the step before this request, when resuming.
    pub continuation: Option<Continuation>,
    /// The step to finish first, when the run resumes after an approval, a
    /// credential request, or a recovery.
    pub resume: Option<Resume>,
    /// The step a run without a recorded reply starts at, when the Space
    /// recovers it after an interruption.
    pub start_step: u32,
    /// The tools the Model may call; the built-in tools unless the Space
    /// names others.
    pub tools: Vec<ToolSpec>,
    /// Whether the run resumes after a User held its screen: the first
    /// Computer action it takes must observe the screen before any input
    /// action.
    pub observe_before_input: bool,
    /// Whether an empty final reply is a silent success.
    pub allow_silent: bool,
    /// Whether the Model may return an empty reply for the loop to judge.
    pub allow_empty: bool,
    /// Whether pending Steer attachments may inject image pixels.
    pub reads_images: bool,
    /// The vendor-native web tools each Model step of this Run enables, when the
    /// Space's web routing chose native search over its own web tools.
    pub native_web_search: Option<NativeWebSearchSpec>,
    /// How long-run step checkpoints frame their reminder for this Run.
    pub long_run_checkpoint: LongRunCheckpoint,
}

/// The web tools one Model step offers, returned by [`Recorder::web_search_plan`].
///
/// The loop applies a plan before every step, so a Run can switch from a
/// vendor-native search that a Provider refused to its own built-in tools (or
/// back) without losing the rest of its search and page-reading ability.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebSearchStepPlan {
    /// The vendor-native web tools the step enables, when any.
    pub native_web_search: Option<NativeWebSearchSpec>,
    /// Whether the built-in `web_search` tool is offered.
    pub offer_web_search: bool,
    /// Whether the built-in `web_fetch` tool is offered.
    pub offer_web_fetch: bool,
}

impl RunRequest {
    /// Builds a request with the built-in tools.
    #[must_use]
    pub fn new(system: impl Into<String>, history: Vec<Message>, max_output: u32) -> Self {
        Self {
            system: system.into(),
            static_system_bytes: None,
            history,
            max_output,
            max_output_stated: true,
            context_window: 0,
            thinking: None,
            continuation: None,
            resume: None,
            start_step: 1,
            tools: tools::specs(),
            observe_before_input: false,
            allow_silent: false,
            allow_empty: false,
            reads_images: false,
            native_web_search: None,
            long_run_checkpoint: LongRunCheckpoint::Interactive,
        }
    }

    /// Sets whether `max_output` was authoritatively stated and should be
    /// enforced on the wire.
    #[must_use]
    pub fn with_max_output_stated(mut self, stated: bool) -> Self {
        self.max_output_stated = stated;
        self
    }

    /// Sets where the static prefix of the system instruction ends, in bytes.
    #[must_use]
    pub fn with_static_system_bytes(mut self, static_system_bytes: Option<usize>) -> Self {
        self.static_system_bytes = static_system_bytes;
        self
    }

    /// Sets the Model's context window in tokens; zero means unknown.
    #[must_use]
    pub fn with_context_window(mut self, context_window: u32) -> Self {
        self.context_window = context_window;
        self
    }

    /// Names the tools the Model may call, in place of the built-in tools.
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.tools = tools;
        self
    }

    /// Resumes the run from a step that waited for an approval.
    #[must_use]
    pub fn with_resume(mut self, resume: Resume) -> Self {
        self.resume = Some(resume);
        self
    }

    /// Starts a recovered run at a step when the record has no reply to
    /// replay; the step itself is safe to call again.
    #[must_use]
    pub fn with_start_step(mut self, step: u32) -> Self {
        self.start_step = step;
        self
    }

    /// Makes the run observe the screen before its first input action, for a
    /// run that resumes after a User held it.
    #[must_use]
    pub fn with_observe_before_input(mut self, observe: bool) -> Self {
        self.observe_before_input = observe;
        self
    }

    /// Allows a final reply with no text to succeed silently.
    pub fn with_allow_silent(mut self, allow: bool) -> Self {
        self.allow_silent = allow;
        self
    }

    /// Allows an empty Model reply to reach the loop's final-outcome judgment.
    pub fn with_allow_empty(mut self, allow: bool) -> Self {
        self.allow_empty = allow;
        self
    }

    /// Sets whether this Model reads image pixels attached to pending Steers.
    #[must_use]
    pub fn with_reads_images(mut self, reads_images: bool) -> Self {
        self.reads_images = reads_images;
        self
    }

    /// Sets the vendor-native web tools each Model step of this Run enables.
    ///
    /// Only a conversational Run step whose routing chose native search sets
    /// one; private calls such as compaction never inherit it.
    #[must_use]
    pub fn with_native_web_search(
        mut self,
        native_web_search: Option<NativeWebSearchSpec>,
    ) -> Self {
        self.native_web_search = native_web_search;
        self
    }

    /// Sets the thinking level every Model call in the run uses.
    #[must_use]
    pub fn with_thinking(mut self, thinking: Option<neha::surface::ThinkingLevel>) -> Self {
        self.thinking = thinking;
        self
    }

    /// Sets the provider-native state a recovered run continues from.
    #[must_use]
    pub fn with_continuation(mut self, continuation: Option<Continuation>) -> Self {
        self.continuation = continuation;
        self
    }

    /// Sets how long-run step checkpoints frame their reminder for this Run.
    #[must_use]
    pub fn with_long_run_checkpoint(mut self, checkpoint: LongRunCheckpoint) -> Self {
        self.long_run_checkpoint = checkpoint;
        self
    }
}

/// One User Message that steered the Run and that this request reads.
///
/// The record keeps the Message; the loop appends its text and any attached
/// pictures as the next User turn, and the reply records which Messages it
/// consumed so a restart rebuilds the same request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Steer {
    /// The recorded Message.
    pub message: Id,
    /// The text the Model reads.
    pub text: String,
    /// The pictures the Model reads with this Steer, within the turn budget.
    pub pictures: Vec<Picture>,
}

/// One finished Subagent Run this request reads as delivery data.
///
/// The parent Bot answers its User; the final text of a Subagent is data the
/// parent weighs, never a Message of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// The finished Subagent Run.
    pub run: Id,
    /// The text the parent reads.
    pub text: String,
}

/// A step that waited for an approval or a credential request and now
/// continues.
#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    /// The step to continue.
    pub step: u32,
    /// The text the Model wrote with the step's calls.
    pub content: Option<String>,
    /// The step's calls as the record keeps them.
    pub calls: Vec<RecordedCall>,
    /// The position of the first call the run did not finish. The calls
    /// before it replay from the record: a Computer action's result is the one
    /// the record gives back, and a memory call's answer is the one it
    /// recorded. The calls from it run again.
    pub from: usize,
    /// The approved action's identifier, which the call at `from` keeps when
    /// it runs.
    pub approved_action: Option<Id>,
    /// The usage of the reply that made the step, which the run's usage starts from.
    pub usage: Usage,
    /// Whether every call of this step already has a recorded result. The
    /// loop then records the step and moves on without running an action.
    pub recovered: bool,
    /// Whether the step resumes after a User held the screen: the calls the
    /// reply made before the handoff did not run, and the step records their
    /// results as calls the run skipped.
    pub handoff: bool,
    /// The calls of this step an earlier wait already recorded as skipped.
    ///
    /// A step that waits after skipping a call keeps the skips it already
    /// recorded, so its final step record holds every call's result.
    pub skipped: Vec<neha::record::SkippedCall>,
    /// Whether the record already keeps the observation a handoff resume
    /// needs: a successful built-in screenshot whose picture was recorded
    /// after the latest handoff resume.
    ///
    /// A screenshot replayed from before that resume shows the screen as the
    /// User left it, so it is no fresh look and does not clear the guard.
    pub observation_recorded: bool,
    /// Provider-native state the reply produced.
    pub continuation: Option<Continuation>,
    /// The web searches and page reads the reply recorded, so the resumed step
    /// keeps the same activity the finished reply carries.
    pub web_activities: Vec<WebActivityRecord>,
}

/// A tool call as the record keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordedCall {
    /// The identifier the call's tool result answers under; see [`call_id`].
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The MCP server the call names, when the record kept one.
    ///
    /// A replay pins the server: a replacement registered under the same name
    /// must never run a call the answer was made for another server.
    pub server: Option<Id>,
    /// The tool's original name in that server.
    pub tool_name: Option<String>,
    /// The Model's arguments as JSON; a refused call too large to keep is
    /// summarized instead.
    pub arguments: Value,
    /// Why the loop refused the call before anything ran; `None` when the call can run.
    pub refused: Option<String>,
}

/// Whether an action may start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The action runs.
    Allow,
    /// The action waits for the User; the run ends with [`RunOutcome::Waiting`].
    Wait,
}

/// Which Run budget dimension is approaching or reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetKind {
    /// The Run's Action count budget.
    Actions,
    /// The Run's wall-clock time budget.
    WallClock,
}

/// How close a Run is to its budget ceiling before the hard limit stops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetPressure {
    /// Comfortably within budget.
    Normal,
    /// Inside the soft wrap-up window: remind the Model once to start converging.
    Approaching(BudgetKind),
    /// Inside the final safety margin: run one tool-free wrap-up turn so
    /// accumulated work can be delivered instead of cut off empty-handed.
    FinalWrapUp(BudgetKind),
}

/// The Run budget that stopped a run at its next safe point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetExceeded {
    /// The run recorded as many Actions as its limit allows.
    Actions {
        /// The number of Actions already recorded.
        used: usize,
        /// The configured Action limit.
        limit: u32,
    },
    /// The run reached its wall-clock deadline.
    WallClock {
        /// How long the run had been running at the check.
        elapsed: Duration,
        /// The configured wall-clock limit.
        limit: Duration,
    },
}

impl BudgetExceeded {
    /// Returns the sentence the Bot tells the User when this budget stops it.
    #[must_use]
    pub fn message(self) -> String {
        match self {
            Self::Actions { used, limit } => format!(
                "I stopped this run at its next safe point because it reached its Action limit: actions used: {used} (limit: {limit})."
            ),
            Self::WallClock { elapsed, limit } => format!(
                "I stopped this run at its next safe point because it reached its wall-clock limit: {} elapsed (limit: {}).",
                duration_text(elapsed),
                duration_text(limit)
            ),
        }
    }
}

fn duration_text(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let millis = duration.subsec_millis();
    if millis == 0 {
        format!("{seconds}s")
    } else {
        format!("{seconds}.{millis:03}s")
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum RunOutcome {
    /// The run reached a final Message or a failure.
    Reply {
        /// The final Message text.
        text: String,
        /// The usage of every step.
        usage: Usage,
        /// Whether the run reached a final answer.
        succeeded: bool,
        /// The stable class of the failure a client can localize, when known.
        error_code: Option<RunFailureCode>,
        /// The failure the record keeps when it is not the reply text itself.
        /// A truncated reply keeps its generated text as the Message and names
        /// the cut here; other failures leave this `None`.
        error: Option<String>,
    },
    /// The run waits for the User.
    Waiting {
        /// What the run waits for.
        waiting: Waiting,
    },
    /// The acting User stopped the run. Nothing more may run, and the Space
    /// records the end the stop command did not: this end carries no Message.
    Cancelled,
    /// The run stood aside before an action, for a User's screen control or
    /// a takeover request. No action is recorded for the one it stood before.
    StandingAside {
        /// Why the Bot stands aside.
        reason: Yield,
        /// The calls of the step already recorded as skipped, when the wait
        /// is not recorded with an action of its own.
        skipped: Vec<neha::record::SkippedCall>,
    },
    /// The Pod owning this Run began draining.
    ///
    /// The current Model attempt or Action was allowed to finish, and nothing
    /// more starts. The Run is neither cancelled nor failed: it stays Running
    /// in the record, and its new owner resumes it from the next step or call.
    Draining,
}

/// What a waiting run waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// A Computer action waits for the User's approval.
    Approval(WaitingApproval),
    /// A credential request waits for the User to save or decline it.
    Credential(WaitingCredential),
    /// A Question waits for the User to answer or skip it.
    Question(WaitingQuestion),
}

/// Why a Bot stands aside from its work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Yield {
    /// A User holds the Bot's screen's keyboard and mouse.
    Control,
    /// The Bot asked the User to take control, and says what they should do.
    ControlRequest {
        /// The request's sentence, which a User reads.
        reason: String,
    },
}

/// The action a run waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingApproval {
    /// The step that holds the action.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The call's identifier, which its tool result answers under.
    pub call: String,
    /// The tool the Model called.
    pub tool: String,
    /// The call's arguments as the record keeps them.
    pub arguments: Value,
    /// The action's identifier, which the action keeps when it runs.
    pub action: Id,
}

/// The credential request a run waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingCredential {
    /// The step that holds the request.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The call's identifier, which its tool result answers under.
    pub call: String,
    /// The tool the Model called.
    pub tool: String,
    /// The call's arguments as the record keeps them.
    pub arguments: Value,
}

/// The Question call a run waits on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingQuestion {
    /// The step that holds the request.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The call's identifier, which its tool result answers under.
    pub call: String,
    /// The tool the Model called.
    pub tool: String,
    /// The call's arguments as the record keeps them.
    pub arguments: Value,
}

/// What one Vault tool call returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VaultAnswer {
    /// The Space answered the call; the text is what the Model reads.
    Answered(String),
    /// The User must answer a credential request first.
    Wait,
}

/// What one Question tool call returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionAnswer {
    /// The Space answered the call; the text is what the Model reads.
    Answered(String),
    /// The Space refused the call without recording a Question event; the loop
    /// records the refusal in the step's `skipped` list so replay recovers it.
    Refused(String),
    /// The User must answer the Question first.
    Wait,
}

/// What one `load_tools` call added to the run.
#[derive(Clone, Debug)]
pub struct LoadedTools {
    /// The text the Model reads as the tool result.
    pub text: String,
    /// The schemas the loop appends to the run's tools.
    pub tools: Vec<ToolSpec>,
}

/// The record seam the loop writes through.
pub trait Recorder {
    /// Records one completed step.
    ///
    /// `skipped` names the calls whose results the step recorded without
    /// running them, after a handoff changed the screen under them.
    /// `web_activities` carries the web searches and page reads the step's
    /// reply already recorded, so a finished Run keeps them after its reply
    /// history is released.
    fn step(
        &mut self,
        step: u32,
        usage: Usage,
        tool_calls: u32,
        skipped: Vec<neha::record::SkippedCall>,
        web_activities: Vec<WebActivityRecord>,
    ) -> impl Future<Output = Result<(), LoopError>> + Send;

    /// Records a Model reply before any of its calls runs.
    ///
    /// `reasoning` is normalized text and redaction; provider-native state
    /// stays in `continuation`.
    /// `web_activities` lists the vendor-native web searches and page reads
    /// the reply ran; a non-empty list taints the Run before any of its calls
    /// asks approval.
    #[allow(clippy::too_many_arguments)]
    fn reply(
        &mut self,
        step: u32,
        content: Option<String>,
        reasoning: Option<ReasoningCapture>,
        calls: Vec<RecordedCall>,
        usage: Usage,
        steers: Vec<Id>,
        deliveries: Vec<Id>,
        continuation: Option<Continuation>,
        web_activities: Vec<WebActivityRecord>,
    ) -> impl Future<Output = Result<(), LoopError>> + Send;

    /// Returns the User Messages that steered this Run and that no reply has
    /// consumed, in the record's order.
    ///
    /// The loop reads them at the boundary of every new Model request and
    /// records the list on the reply it produces. A request that is
    /// interrupted before its reply reaches the record consumes nothing, so
    /// the next start reads the same Messages again.
    fn steers(&mut self) -> impl Future<Output = Result<Vec<Steer>, LoopError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    /// Returns the Steers one request reads, with their visual attachments,
    /// excluding any steer IDs in `already_seen` before spending picture budget.
    ///
    /// The default keeps the text-only recorder contract. A recorder that
    /// owns File bytes can use the already-built history to spend the remainder
    /// of the current turn's picture budget on these pending Messages.
    fn steers_for_request(
        &mut self,
        _messages: &[Message],
        _reads_images: bool,
        already_seen: &[Id],
    ) -> impl Future<Output = Result<Vec<Steer>, LoopError>> + Send {
        let seen: Vec<Id> = already_seen.to_vec();
        let fut = self.steers();
        async move {
            let mut steers = fut.await?;
            if !seen.is_empty() {
                steers.retain(|steer| !seen.contains(&steer.message));
            }
            Ok(steers)
        }
    }

    /// Resolves when a new user Steer (not in `already_seen`) should preempt
    /// an in-flight Model attempt before visible reply text has begun.
    ///
    /// Implementations own debouncing and the visible-text guard: once this
    /// future resolves, the loop drops the in-flight attempt without recording
    /// or consuming it and re-reads pending Steers. The default never resolves.
    fn wait_for_steer_preemption(&self, _already_seen: &[Id]) -> impl Future<Output = ()> + Send {
        std::future::pending()
    }

    /// Records structured telemetry after an in-flight Model attempt was
    /// preempted for a fresh user Steer, including the estimated unbilled
    /// input tokens of the dropped attempt.
    fn note_steer_preemption(&self, _step: u32, _estimated_input_tokens: u64) {}

    /// Returns the finished Subagent Runs this Run has not read yet.
    ///
    /// The loop reads them at the boundary of every Model request and records
    /// the list on the reply, so a finished Subagent is delivered once.
    fn deliveries(&mut self) -> impl Future<Output = Result<Vec<Delivery>, LoopError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    /// Asks whether one action may start under `action`. A call the loop
    /// refused runs nothing and is not asked; every call that can run asks, a
    /// File move included. An action the User already answered is allowed
    /// under its recorded identifier without a second card.
    fn approve(
        &mut self,
        step: u32,
        call: &RecordedCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> impl Future<Output = Result<Authorization, LoopError>> + Send;

    /// Returns what an action the User already answered may do.
    ///
    /// The action runs under its recorded identifier, so the Space resolves
    /// the identity from the record instead of asking again; the answer is
    /// refused when the offer no longer names that identity.
    fn authorized_action(
        &mut self,
        action: Id,
        call: &RecordedCall,
    ) -> impl Future<Output = Result<Authorization, LoopError>> + Send;

    /// Records an action before it runs, with the identities the Space
    /// resolved for it.
    ///
    /// `skipped` names the calls of the step already recorded as skipped
    /// before this one: the start checkpoints them, so a restart between this
    /// action and the step's completion replays every call's result at its
    /// position.
    fn action_started(
        &mut self,
        step: u32,
        action: Id,
        tool: String,
        arguments: Value,
        dispatched: &Dispatched,
        skipped: &[neha::record::SkippedCall],
    ) -> impl Future<Output = Result<(), LoopError>> + Send;

    /// Records an action's result.
    ///
    /// A picture the action made reaches the record with its result: the
    /// recorder stores the picture and records the identity it stores it
    /// under, so a later reader finds the picture without the Computer.
    #[allow(clippy::too_many_arguments)]
    fn action_finished(
        &mut self,
        step: u32,
        action: Id,
        tool: String,
        status: ActionStatus,
        output: ToolOutput,
        error: Option<String>,
        picture: Option<Picture>,
        skipped: &[neha::record::SkippedCall],
    ) -> impl Future<Output = Result<(), LoopError>> + Send;

    /// Runs one memory tool call and returns the answer the Model reads.
    ///
    /// A memory write is a record operation, not an action on the Computer:
    /// it asks no approval, records no started or finished action, and never
    /// reaches the Computer. The answer is recorded, so the same call in a
    /// replay returns it instead of running again.
    fn memory(
        &mut self,
        step: u32,
        call: &RecordedCall,
        request: &tools::MemoryCall,
    ) -> impl Future<Output = Result<ToolOutput, LoopError>> + Send;

    /// Records, or replays, the answer to a memory call the loop refused
    /// before running it.
    ///
    /// A refusal is a memory tool result too: the record keeps the exact text
    /// the Model reads, and a replay returns it instead of refusing again.
    fn memory_refused(
        &mut self,
        step: u32,
        call: &RecordedCall,
        answer: String,
    ) -> impl Future<Output = Result<ToolOutput, LoopError>> + Send;

    /// Asks whether one memory call may run, before its answer is recorded.
    ///
    /// A memory call normally asks nobody. A recorder that wants the User to
    /// confirm a durable write returns `Wait`; the loop then records the wait
    /// under `action` and resumes the same call after the answer.
    fn memory_approval(
        &mut self,
        _step: u32,
        _call: &RecordedCall,
        _action: Id,
        _skipped: &[neha::record::SkippedCall],
        _handoff: bool,
    ) -> impl Future<Output = Result<Authorization, LoopError>> + Send {
        std::future::ready(Ok(Authorization::Allow(Dispatched::default())))
    }

    /// Runs one plan call and returns the answer the Model reads.
    ///
    /// A plan write is a record operation, not an action on the Computer: it
    /// asks no approval, records no started or finished action, and never
    /// reaches the Computer. The record keeps the whole list, and the answer
    /// is derived from it, so a replay returns the same answer instead of
    /// writing the plan again.
    fn plan(
        &mut self,
        step: u32,
        call: &RecordedCall,
        request: &tools::PlanCall,
    ) -> impl Future<Output = Result<ToolOutput, LoopError>> + Send;

    /// Runs one Subagent tool call and returns what the Model reads.
    ///
    /// A Subagent call is a record operation, not an action on the Computer:
    /// it asks no approval and records no started or finished action. The
    /// answer is kept with the record so a replay returns it instead of
    /// spawning a second Subagent.
    fn subagent(
        &mut self,
        step: u32,
        call: &RecordedCall,
        request: &tools::SubagentCall,
    ) -> impl Future<Output = Result<ToolOutput, LoopError>> + Send;

    /// Runs one Vault tool call and returns what the Model reads.
    ///
    /// A Vault call is a record operation by the Space: it starts no action
    /// and asks no approval. A credential request the User must answer ends the
    /// run with [`RunOutcome::Waiting`]; the answer the record keeps is
    /// returned instead of asking again.
    fn vault(
        &mut self,
        step: u32,
        call: &RecordedCall,
    ) -> impl Future<Output = Result<VaultAnswer, LoopError>> + Send;

    /// Runs one Question call and returns what the Model reads.
    ///
    /// A Question is a record operation by the Space: it starts no action and
    /// asks no approval. A Question the User must answer ends the run with
    /// [`RunOutcome::Waiting`]; an answer, skip, or expiry is recorded so a
    /// replay returns the same text.
    fn question(
        &mut self,
        step: u32,
        call: &RecordedCall,
    ) -> impl Future<Output = Result<QuestionAnswer, LoopError>> + Send;

    /// Loads the schemas of the tools the Model named, or searches the catalog.
    ///
    /// A load is a record operation: it asks no approval, starts no action,
    /// and never reaches the Computer. The answer is kept with the record so a
    /// replay appends the same schemas instead of running the call again.
    fn load_tools(
        &mut self,
        _step: u32,
        _call: &RecordedCall,
        _request: &tools::LoadToolsCall,
        _offered: &[ToolSpec],
    ) -> impl Future<Output = Result<LoadedTools, LoopError>> + Send {
        std::future::ready(Err(LoopError::Resume(
            "this run cannot load tools".to_owned(),
        )))
    }

    /// Whether this Run may end without a Message at this step.
    ///
    /// The Space answers from the record: a Run that already handed work off,
    /// or an unaddressed Run that admitted a silent answer, may finish with no
    /// text. A Run that must answer cannot.
    fn may_end_silently(&mut self) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }

    /// Whether newer User steers have arrived for this Run beyond
    /// `consumed_steers`.
    ///
    /// When a Run that cannot end silently returns `NO_REPLY` while a newer
    /// steer is already waiting, the loop skips the pre-steer nudge so the
    /// next step can read that steer instead of retrying on stale context.
    fn has_unread_steers(&mut self, _consumed_steers: &[Id]) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }

    /// Returns the instruction a compaction rebuilt for the next request, or
    /// `None` when the request keeps the one it carries.
    ///
    /// The Space freezes the instruction at Run start: the steps of one Run
    /// share a byte-identical prefix even when the Bot writes a plan or a
    /// memory, and only a compaction replaces it with a rebuilt one.
    fn instruction(&mut self) -> impl Future<Output = Result<Option<String>, LoopError>> + Send {
        std::future::ready(Ok(None))
    }

    /// Returns where the static prefix of the current instruction ends, in
    /// bytes, after [`Self::instruction`] replaced it.
    fn instruction_static_bytes(&mut self) -> impl Future<Output = Option<usize>> + Send {
        std::future::ready(None)
    }

    /// Returns the one-shot sentence a resumed request reads, if it has one.
    ///
    /// The loop appends it to the projection it sends and to no other copy:
    /// the system Message and the history stay untouched, so the next request
    /// carries it neither as a Message nor as a prefix break.
    fn one_shot_note(&mut self) -> impl Future<Output = Result<Option<String>, LoopError>> + Send {
        std::future::ready(Ok(None))
    }

    /// Returns a transient per-request reminder (such as a periodic Task
    /// status check on a long Run), merged onto the projection's trailing User
    /// turn without mutating history or the frozen system prefix.
    fn step_reminder(&mut self) -> impl Future<Output = Result<Option<String>, LoopError>> + Send {
        std::future::ready(Ok(None))
    }

    /// Returns the sentence that asks a Model to answer instead of writing the
    /// silent sentinel, when this Run must deliver what it just read.
    ///
    /// `consumed_deliveries` names the finished Subagent Runs the request that
    /// produced the silent reply already read. A Space answers `Some` only when
    /// that reply would otherwise swallow a result the User is waiting for; the
    /// loop then retries once with the sentence and keeps the deliveries
    /// consumed, so the retry reads the same work.
    fn silent_reply_nudge(
        &mut self,
        _consumed_deliveries: &[Id],
    ) -> impl Future<Output = Option<String>> + Send {
        std::future::ready(None)
    }

    /// Compacts the conversation into a projection the next request sends.
    ///
    /// The record keeps every Message; the returned projection is a summary of
    /// the earlier span as a User Message, followed by the original text after
    /// the cut. It carries no system Message unless the Space rebuilt one (a
    /// silent note turn can change the prompt). `tools` is the request's own
    /// tool table: a silent note turn that reuses it keeps the provider's
    /// cached prefix warm while it writes notes. `None` means the conversation
    /// has no span a summary can replace, so the loop sends the request it
    /// would have sent.
    ///
    /// `mode` names which of the Run's two compaction slots the call spends:
    /// the pressure compaction at the context threshold or the passive
    /// recovery from a Provider's context-too-large refusal. The loop checks
    /// each slot on its own, so a pressure attempt never blocks recovery.
    ///
    /// `retain_tokens` is the recent-history budget the compaction keeps raw:
    /// pressure compaction keeps the input budget's retention share, while
    /// recovering from a Provider's context-too-large refusal passes zero so
    /// the tail can shrink enough to retry.
    fn compact(
        &mut self,
        step: u32,
        messages: &[Message],
        tools: &[ToolSpec],
        mode: CompactionMode,
        retain_tokens: u32,
    ) -> impl Future<Output = Result<Option<Compaction>, LoopError>> + Send;

    /// Returns whether the acting User stopped this run.
    ///
    /// The loop asks before each step and each request, so a stop takes effect
    /// at the next boundary. The record's own guard refuses an append a stop
    /// overtook, so no event outlives the run either way. A recorder with no
    /// stop channel never stops.
    fn cancelled(&mut self) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }

    /// Returns whether the Pod owning this Run began draining.
    ///
    /// A drain lets the current Model attempt or Action finish, then stops
    /// before the next one. The loop asks before each step and each tool
    /// call, so the Run ends with [`RunOutcome::Draining`] and stays Running
    /// in the record for its new owner to resume. A recorder with no drain
    /// channel never drains.
    fn draining(&mut self) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }

    /// Returns the Run budget reached at this safe step boundary, if any.
    /// The loop asks before each Model request and stops with an explanation
    /// rather than starting another request or Action.
    fn budget_exceeded(&mut self) -> impl Future<Output = Option<BudgetExceeded>> + Send {
        std::future::ready(None)
    }

    /// Returns whether this Run is approaching its Action or wall-clock budget
    /// ceiling, so the loop can ask the Model to wrap up and deliver its
    /// accumulated work before the hard budget stops the Run.
    fn budget_pressure(&mut self) -> impl Future<Output = BudgetPressure> + Send {
        std::future::ready(BudgetPressure::Normal)
    }

    /// Returns the web tools the next Model step offers, or `None` to keep
    /// the current offer.
    ///
    /// The loop asks before every step, a resumed step included. A plan that
    /// differs from the current offer swaps only the built-in `web_search`
    /// and `web_fetch` schemas and the native web setting; every other tool
    /// keeps its order, and an unchanged plan touches nothing, so a Provider's
    /// cached prompt prefix stays warm.
    fn web_search_plan(
        &mut self,
    ) -> impl Future<Output = Result<Option<WebSearchStepPlan>, LoopError>> + Send {
        std::future::ready(Ok(None))
    }
}

/// Which of a Run's two compaction slots one compaction call spends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionMode {
    /// Proactive pressure compaction at the context threshold, retaining a
    /// recent tail of the history raw.
    Pressure,
    /// Passive recovery after a Provider refused the request as too large;
    /// the compaction retains no tail so the retry can shrink enough.
    Overflow,
}

/// What one compaction replaces in the loop's projection.
pub struct Compaction {
    /// The system Message the next request reads, when the Space rebuilt it.
    pub system: Option<String>,
    /// Where the static prefix of the rebuilt system Message ends, in bytes.
    pub static_system_bytes: Option<usize>,
    /// The Messages after the system Message.
    pub messages: Vec<Message>,
}

/// The skill and script one action runs, resolved before the action starts.
///
/// A record names a script's skill by its identifier and the script's bytes by
/// their digest, so a replay credits the exact code that ran and never a
/// replacement under the same names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptIdentity {
    /// The installed skill.
    pub skill: Id,
    /// The script's file name within the skill.
    pub name: String,
    /// The digest of the script's bytes.
    pub sha256: String,
}

/// The identity a server-given tool call runs under.
///
/// A record names such a call by its server's id and the tool's original name,
/// never by the name the Model sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpIdentity {
    /// The server.
    pub server: Id,
    /// The tool's original name, as the server spells it.
    pub tool: String,
}

/// What the Space resolved for one action before it starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dispatched {
    /// The skill and script the action runs, when it runs one.
    pub script: Option<ScriptIdentity>,
    /// The server and tool the action calls, when it calls one.
    pub mcp: Option<McpIdentity>,
    /// The Computer the action runs on, when the Space resolved one.
    ///
    /// A Run with one Computer leaves it absent and the runtime uses its Home
    /// Computer.
    pub computer: Option<neha::id::Id>,
    /// The arguments an answered outgoing-draft card replaced for this
    /// action; absent keeps the recorded call's own arguments.
    pub effective_arguments: Option<serde_json::Value>,
    /// The exact `http://` origin the User approved once for a non-card Vault
    /// browser fill. Only an answered approval sets it; absent keeps the
    /// daemon's strict HTTPS-only check.
    pub approved_http_origin: Option<String>,
}

/// What the Space decided about one action before it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Authorization {
    /// The action may start, with the identities the Space resolved for it.
    Allow(Dispatched),
    /// The User must answer first.
    Wait(Dispatched),
    /// The action cannot run at all, and its failed result says why.
    Refuse(String),
}

/// What a run works with: its Computer, and the tools the Space serves itself.
pub trait Runtime: ComputerRuntime {
    /// Serves one tool call the Space runs itself: a skill's body, or a
    /// script it delivers to the Computer. The action is the identity the
    /// record gave it, so the Space can check what the answer covered. A
    /// refusal is a failed action, never a lost one.
    fn serve(
        &self,
        action: Id,
        call: SpaceCall,
    ) -> impl Future<Output = Result<ActionResult, LoopError>> + Send;

    /// Serves one Space call on the Computer the Space resolved.
    ///
    /// A skill's script runs as a Computer action, so the target the answer
    /// selected must reach it. The default serves on the Run's Home Computer,
    /// which is right for every runtime that serves one Computer.
    fn serve_on(
        &self,
        computer: Option<neha::id::Id>,
        action: Id,
        call: SpaceCall,
    ) -> impl Future<Output = Result<ActionResult, LoopError>> + Send {
        let _ = computer;
        self.serve(action, call)
    }

    /// Serves one Space call with the one-time `http://` origin an answered
    /// approval pinned for a non-card Vault browser fill.
    ///
    /// Only an approved card supplies it; every other call keeps `None` and
    /// the daemon's strict HTTPS-only check.
    fn serve_on_approved(
        &self,
        computer: Option<neha::id::Id>,
        approved_http_origin: Option<&str>,
        action: Id,
        call: SpaceCall,
    ) -> impl Future<Output = Result<ActionResult, LoopError>> + Send {
        let _ = approved_http_origin;
        self.serve_on(computer, action, call)
    }

    /// Runs one Computer action on the Computer the Space resolved.
    ///
    /// The default answers on the Run's Home Computer, which is what every
    /// runtime that serves one Computer does. A runtime that can reach more
    /// than one computer binds the target here.
    fn execute_on(
        &self,
        computer: Option<neha::id::Id>,
        action: neha::computer::Action,
    ) -> impl Future<Output = ActionResult> + Send {
        let _ = computer;
        ComputerRuntime::execute(self, action)
    }

    /// Serves one managed process call on the Computer the Space resolved.
    ///
    /// A runtime that reaches real sessions answers here; one that cannot
    /// refuses in words the Model can act on. The call is recorded like any
    /// other Computer action, but its frame does not enter the Computer's
    /// serial action queue: a read may wait for output.
    fn process_on(
        &self,
        computer: Option<neha::id::Id>,
        call: neha::computer::ProcessCall,
    ) -> impl Future<Output = ActionResult> + Send {
        let _ = (computer, call);
        std::future::ready(ActionResult::failed(
            "this Computer does not serve managed process sessions",
        ))
    }

    /// Binds the reply one Model request now begins to the observation the run
    /// holds, for the dispatch of that reply's calls.
    ///
    /// The loop calls this once before each ordinary Model request. The runtime
    /// keeps the binding: a picture the reply's own screenshot takes does not
    /// move it, so an input action the reply asks for is judged against the
    /// observation the Model decided from, and a later request binds the newer
    /// one. A run that continues a recorded reply recovers its binding from the
    /// record instead of asking again.
    fn begin_decision(&self);

    /// Returns why the Bot must stand aside before its next Computer action,
    /// when it must.
    ///
    /// The loop asks right before an action would start: a run whose screen a
    /// User holds ends without running or recording that action, and resumes
    /// from the record once the User is done. `screen_input` says the action
    /// changes the screen's keyboard or mouse; a screen that changed hands
    /// since the run's current decision observed it makes such an action stale
    /// even while no User holds it.
    fn yield_point(
        &self,
        screen_input: Option<bool>,
    ) -> impl Future<Output = Option<Yield>> + Send {
        let _ = screen_input;
        std::future::ready(None)
    }

    /// Whether one screen/app call targets this Run's Home Computer screen.
    ///
    /// Home screen handoff observation gates and stale-generation stand-aside
    /// apply only to calls targeting the Home Computer's screen; an `app_*`
    /// call routed to a granted Local Computer does not touch Home's screen.
    fn targets_home_screen(&self, _tool: &str, _arguments: &serde_json::Value) -> bool {
        true
    }

    /// Returns why a call the Space just served wants the run to wait.
    ///
    /// A served call can ask the User to take control: the run stands aside
    /// with the call's own answer recorded, and the resume continues after it.
    fn standing_aside(&self) -> Option<Yield> {
        None
    }

    /// Returns whether the Run has handed work to another Bot and may end silently.
    fn may_finish_silently(&self) -> bool {
        false
    }
}

/// Whether one parsed call runs on the Computer.
///
/// A plain action does, and so does a skill's script: the Space delivers the
/// script to the Computer as an action, so it must stand aside for a User who
/// holds the screen exactly like one. A `screen_act` batch runs its commands
/// there too. A skill's body, a takeover request, an MCP call, a memory write,
/// a plan write, and the web tools are served by the Space and run nothing on
/// the Computer.
fn runs_on_computer(call: &Result<tools::Call, String>) -> bool {
    matches!(
        call,
        Ok(tools::Call::Computer(_)
            | tools::Call::Process(_)
            | tools::Call::Space(
                tools::SpaceCall::Script { .. }
                    | tools::SpaceCall::ScreenAct(_)
                    | tools::SpaceCall::AppAct(_)
                    | tools::SpaceCall::BrowserAct(_)
                    | tools::SpaceCall::AppTypeSecret { .. }
            ))
    )
}

/// Applies one step's web route to the Run's tool table and native web fields.
///
/// Only the built-in `web_search` and `web_fetch` schemas move; every other
/// tool keeps its place, and a plan matching the current table changes
/// nothing, so a Provider's cached prompt prefix stays warm.
fn apply_web_search_step_plan(
    tools: &mut Vec<ToolSpec>,
    native_web_search: &mut Option<NativeWebSearchSpec>,
    plan: &WebSearchStepPlan,
) {
    *native_web_search = plan.native_web_search;
    let is_web = |name: &str| name == tools::WEB_SEARCH || name == tools::WEB_FETCH;
    let has_search = tools.iter().any(|tool| tool.name == tools::WEB_SEARCH);
    let has_fetch = tools.iter().any(|tool| tool.name == tools::WEB_FETCH);
    if has_search == plan.offer_web_search && has_fetch == plan.offer_web_fetch {
        return;
    }
    let position = tools.iter().position(|tool| is_web(&tool.name));
    tools.retain(|tool| !is_web(&tool.name));
    let wanted: Vec<ToolSpec> = tools::web_specs()
        .into_iter()
        .filter(|spec| match spec.name.as_str() {
            tools::WEB_SEARCH => plan.offer_web_search,
            tools::WEB_FETCH => plan.offer_web_fetch,
            _ => false,
        })
        .collect();
    let at = position.unwrap_or(tools.len());
    tools.splice(at..at, wanted);
}

/// How many consecutive failures of one signature earn a convergence hint.
const FAILURE_STREAK_THRESHOLD: u8 = 3;

/// How many consecutive failures of one signature trip the hard circuit breaker,
/// ending the run with one final tool-free wrap-up reply.
const FAILURE_STREAK_BREAKER: u8 = 6;

/// What the Model reads when the same failing call is batched again after the
/// repeated-failure circuit breaker has already tripped in this step.
const BREAKER_BATCH_REFUSAL: &str = "This tool call already failed repeatedly in a row, so it \
     was not run again. Stop repeating it and explain what is blocking you to the User.";

/// What the Model reads when a call that kept returning the same result is
/// batched again after the repeated-success circuit breaker has tripped.
///
/// It says "returned the same result", not "failed": the call succeeded every
/// time, and a Model told otherwise could report a failure the User never had.
const REPEAT_BATCH_REFUSAL: &str = "This tool call already returned the same result repeatedly, \
     so it was not run again. Stop repeating it and tell the User what you already have.";

/// What the record says about a call a Model emitted on the tool-free wrap-up
/// turn, where tools were disabled and nothing ran.
///
/// It names the disabled tools rather than the repeated call, because the
/// Model may have emitted a different call this time and that one was never
/// repeated at all.
const WRAP_UP_TOOLS_DISABLED: &str = "Tool calls are disabled for this final reply, so this \
     call was not run.";

/// The argument keys that name what a tool acts on, most specific first.
const FAILURE_TARGET_KEYS: [&str; 3] = ["command", "path", "name"];

/// How a dispatched tool call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailureKind {
    /// The tool returned a failure.
    Failed,
    /// The tool ran past its limit and was stopped.
    TimedOut,
}

/// The identity of one repeated tool failure.
///
/// The signature names the tool, what it acted on (a normalized command, path,
/// or name), and how it failed, so a different tool, target, or failure kind
/// starts a new streak.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FailureSignature {
    tool: String,
    target: Option<String>,
    kind: FailureKind,
}

impl FailureSignature {
    /// Returns the signature of one dispatched action's result, or `None` for a
    /// success or an unknown result, neither of which is a failure.
    fn of(tool: &str, arguments: &Value, status: ActionStatus) -> Option<Self> {
        let kind = match status {
            ActionStatus::Failed => FailureKind::Failed,
            ActionStatus::TimedOut => FailureKind::TimedOut,
            ActionStatus::Succeeded | ActionStatus::Unknown => return None,
        };
        Some(Self {
            tool: tool.to_owned(),
            target: failure_target(arguments),
            kind,
        })
    }
}

/// Returns the normalized target a call's arguments name: its command, path, or
/// name, trimmed with whitespace runs collapsed to one space.
fn failure_target(arguments: &Value) -> Option<String> {
    let object = arguments.as_object()?;
    FAILURE_TARGET_KEYS.iter().find_map(|key| {
        let text = object.get(*key)?.as_str()?;
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!normalized.is_empty()).then_some(normalized)
    })
}

/// A run of consecutive dispatched failures of one signature.
#[derive(Default)]
struct FailureStreak {
    signature: Option<FailureSignature>,
    count: u8,
    hinted: bool,
    tripped: bool,
    /// The hint the next Model request reads, queued once per threshold.
    pending_hint: Option<String>,
}

impl FailureStreak {
    /// Records one dispatched action's result.
    ///
    /// A tripped breaker already decided how this Run ends, so later calls in
    /// the same step never clear or overwrite it. Otherwise, a success clears
    /// the streak (including a hint not yet read), a different failure
    /// signature starts a new streak at one, and the same signature
    /// accumulates. The streak's third failure queues the convergence hint for
    /// the next request, and the sixth consecutive failure trips the circuit
    /// breaker so the next request disables tools for one final wrap-up reply.
    fn observe(&mut self, tool: &str, arguments: &Value, status: ActionStatus) {
        if self.tripped {
            return;
        }
        if status == ActionStatus::Succeeded {
            *self = Self::default();
            return;
        }
        let Some(signature) = FailureSignature::of(tool, arguments, status) else {
            return;
        };
        if self.signature.as_ref() == Some(&signature) {
            self.count = self.count.saturating_add(1);
        } else {
            *self = Self::default();
            self.signature = Some(signature);
            self.count = 1;
        }
        if self.count == FAILURE_STREAK_THRESHOLD && !self.hinted {
            self.hinted = true;
            self.pending_hint = self.signature.as_ref().map(repeated_failure_hint);
        }
        if self.count >= FAILURE_STREAK_BREAKER && !self.tripped {
            self.tripped = true;
            self.pending_hint = self.signature.as_ref().map(repeated_failure_breaker_hint);
        }
    }

    /// Ends the active streak, including a hint not yet read.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes the convergence or breaker hint the next Model request reads.
    pub(super) fn take_hint(&mut self) -> Option<String> {
        self.pending_hint.take()
    }

    /// Whether the circuit breaker has tripped for the active streak.
    pub(super) fn is_tripped(&self) -> bool {
        self.tripped
    }

    /// Returns the tripped signature, if the breaker is open.
    fn tripped_signature(&self) -> Option<&FailureSignature> {
        self.tripped.then_some(self.signature.as_ref()).flatten()
    }

    /// Whether another call in the same step targets the already-tripped call.
    fn blocks(&self, tool: &str, arguments: &Value) -> bool {
        self.tripped_signature().is_some_and(|signature| {
            signature.tool == tool && signature.target == failure_target(arguments)
        })
    }
}

/// How many consecutive successes of one identical call, with an identical
/// result, earn the convergence hint.
///
/// A successful call that changes nothing is the same idle spin as a failing
/// one: the Model already has the answer it is asking for again. The two rules
/// share the threshold so one bound decides how long a Run may drift, but each
/// keeps its own streak: a success ends the failure one, and the two must not
/// erase each other's state.
const REPEAT_STREAK_THRESHOLD: u8 = FAILURE_STREAK_THRESHOLD;

/// The identity of one call whose success keeps returning the same result.
///
/// The key names the tool, its normalized arguments, and a fingerprint of what
/// it returned, so any of the three changing starts a new streak: a different
/// target or a result with new text is progress, not spinning in place.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RepeatKey {
    tool: String,
    /// The arguments that identify the call, canonicalized; `None` when they
    /// are not a JSON object, so there is no field set to normalize.
    arguments: Option<String>,
    fingerprint: u64,
}

/// A run of consecutive successful calls of one key that returned the same
/// result.
///
/// This is the success counterpart of [`FailureStreak`], and it is deliberately
/// a separate streak: a failure streak ends the moment a call succeeds, so the
/// two rules would otherwise erase each other's state. What they share is how a
/// Run reacts — one hint, one tool-free wrap-up — not when they accumulate.
#[derive(Default)]
struct RepeatStreak {
    key: Option<RepeatKey>,
    count: u8,
    /// Whether the active streak already queued its convergence hint.
    hinted: bool,
    /// Whether this Run already tripped its circuit breaker.
    tripped: bool,
    /// The step that last counted, so a batch of identical calls in one step
    /// counts once.
    step: Option<u32>,
    /// The hint the next Model request reads, queued once per threshold.
    pending_hint: Option<String>,
}

impl RepeatStreak {
    /// Records one dispatched action's result against the repeated-success
    /// streak.
    ///
    /// A transparent record tool (`plan`, Memory) leaves the streak alone. Any
    /// other non-succeeding action breaks an active consecutive success streak
    /// so separated successes across an intervening failure never look
    /// consecutive; a tool whose answer is new information (`ask_user`, a
    /// takeover or credential request) also ends it.
    #[allow(clippy::too_many_arguments)]
    fn observe_success(
        &mut self,
        tool: &str,
        is_mcp: bool,
        arguments: &Value,
        step: u32,
        status: ActionStatus,
        output_text: &str,
        pictures: &[Picture],
    ) {
        // A tripped breaker already decided how this Run ends. A call after it
        // in the same step must not overwrite the key the stop reply names, drop
        // the wrap-up hint, or re-arm the streak, so nothing is observed once
        // the breaker is open.
        if self.tripped {
            return;
        }
        if repeats_transparently(tool, is_mcp) {
            return;
        }
        if status != ActionStatus::Succeeded {
            self.clear();
            return;
        }
        if resets_repeat_on_success(tool, is_mcp) {
            self.clear();
            return;
        }
        self.observe(tool, is_mcp, arguments, step, status, output_text, pictures);
    }

    /// Records one successful call's result against the active streak.
    ///
    /// The same key in the same step counts once: a reply that batches five
    /// identical calls is one decision, not five, and counting each would trip
    /// the breaker on a single step. A new key starts a fresh streak (resetting
    /// `hinted` alongside the count, matching [`FailureStreak`]), so a later
    /// stuck streak in the same Run still receives its convergence reminder.
    /// The caller stops feeding this streak once the breaker trips, so a later
    /// call cannot move the key it names.
    #[allow(clippy::too_many_arguments)]
    fn observe(
        &mut self,
        tool: &str,
        is_mcp: bool,
        arguments: &Value,
        step: u32,
        status: ActionStatus,
        output_text: &str,
        pictures: &[Picture],
    ) {
        let key = RepeatKey {
            tool: tool.to_owned(),
            arguments: canonical_arguments(tool, is_mcp, arguments),
            fingerprint: result_fingerprint(status, output_text, pictures),
        };
        if self.key.as_ref() == Some(&key) {
            if self.step == Some(step) {
                return;
            }
            self.count = self.count.saturating_add(1);
        } else {
            self.key = Some(key);
            self.count = 1;
            self.hinted = false;
            self.pending_hint = None;
        }
        self.step = Some(step);
        if self.count == REPEAT_STREAK_THRESHOLD && !self.hinted {
            self.hinted = true;
            self.pending_hint = self.key.as_ref().map(repeated_success_hint);
        }
        if self.count >= FAILURE_STREAK_BREAKER && !self.tripped {
            self.tripped = true;
            self.pending_hint = self.key.as_ref().map(repeated_success_breaker_hint);
        }
    }

    /// Ends the active streak, including a hint not yet read.
    ///
    /// A Steer or a successful Question changes what the Run should do next, so
    /// what repeated before it is no longer idle spinning. The flags go too: the
    /// Run's direction changed, and a fresh direction earns its own reminder.
    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes the convergence or breaker hint the next Model request reads.
    fn take_hint(&mut self) -> Option<String> {
        self.pending_hint.take()
    }

    /// Whether the circuit breaker has tripped for the active streak.
    fn is_tripped(&self) -> bool {
        self.tripped
    }

    /// Returns the tripped key, if the breaker is open.
    fn tripped_key(&self) -> Option<&RepeatKey> {
        self.tripped.then_some(self.key.as_ref()).flatten()
    }

    /// Whether another call in the same step repeats the already-tripped call.
    fn blocks(&self, tool: &str, is_mcp: bool, arguments: &Value) -> bool {
        self.tripped_key().is_some_and(|key| {
            key.tool == tool && key.arguments == canonical_arguments(tool, is_mcp, arguments)
        })
    }
}

/// Returns whether a call targets an MCP server, whether known from the
/// resumed record, the approved dispatch identity, or the parsed tool call.
///
/// On a live step `recorded.server` is still `None` before approval, so checking
/// `dispatched.mcp` and the parsed `SpaceCall::Mcp` ensures live MCP arguments
/// are never stripped as built-in `summary`/`label` display fields or matched
/// against built-in tool names.
fn is_mcp_call(
    recorded_server: Option<Id>,
    dispatched: Option<&Dispatched>,
    parsed: &Result<tools::Call, String>,
) -> bool {
    recorded_server.is_some()
        || dispatched.is_some_and(|dispatched| dispatched.mcp.is_some())
        || matches!(
            parsed,
            Ok(tools::Call::Space(
                tools::SpaceCall::Mcp { .. } | tools::SpaceCall::InvokeMcp(_)
            ))
        )
}

/// Returns the sentence a Model reads when a batched call targets a call whose
/// circuit breaker already tripped in this step, or `None` when neither breaker
/// covers it.
///
/// The failure breaker and the repeated-success breaker share the batch refusal
/// path but not the story they tell, so the sentence follows whichever tripped.
fn breaker_refusal(
    failure: &FailureStreak,
    repeat: &RepeatStreak,
    tool: &str,
    is_mcp: bool,
    arguments: &Value,
) -> Option<String> {
    if failure.blocks(tool, arguments) {
        Some(BREAKER_BATCH_REFUSAL.to_owned())
    } else if repeat.blocks(tool, is_mcp, arguments) {
        Some(REPEAT_BATCH_REFUSAL.to_owned())
    } else {
        None
    }
}

/// Whether a built-in tool's success says nothing about progress, so it neither
/// counts nor resets a repeat streak.
///
/// These are the record tools that leave a durable note: writing or clearing a
/// plan and remembering, forgetting, or reading the Memory list are how the
/// Model records its own intent. Reading memories twice is not spinning in
/// place, and a plan write between two identical reads must not hide them.
fn repeats_transparently(tool: &str, is_mcp: bool) -> bool {
    !is_mcp
        && matches!(
            tool,
            neha::tool::PLAN
                | neha::tool::REMEMBER
                | neha::tool::FORGET
                | neha::tool::LIST_MEMORIES
        )
}

/// Whether a built-in tool's successful answer is new information that ends a
/// repeat streak.
///
/// A Question answers with the acting User's own words and a takeover or
/// credential request hands control to them: after any of those the Run has new
/// information to act on, so what it was repeating before is no longer idle
/// spinning. Their failures still count through [`FailureStreak`].
fn resets_repeat_on_success(tool: &str, is_mcp: bool) -> bool {
    !is_mcp
        && matches!(
            tool,
            neha::tool::ASK_USER | neha::tool::REQUEST_CONTROL | neha::tool::REQUEST_CREDENTIAL
        )
}

/// Returns the arguments that identify one call, with display-only text
/// stripped and object keys in a fixed order.
///
/// Two calls mean the same thing when their identity arguments are equal, but
/// JSON object order is not part of that meaning and the Model may reorder it.
/// Canonicalizing here lets the streak compare values rather than text, and
/// gives the hint one stable spelling of what was repeated.
///
/// Only a built-in call (`!is_mcp`) carries display-only `summary`/`label`
/// fields to strip; an MCP server owns its arguments, so they stay whole.
fn canonical_arguments(tool: &str, is_mcp: bool, arguments: &Value) -> Option<String> {
    let identity = if is_mcp {
        std::borrow::Cow::Borrowed(arguments)
    } else {
        neha::tool::identity_arguments_for_tool(tool, None, arguments)
    };
    let Value::Object(_) = identity.as_ref() else {
        return None;
    };
    let mut canonical = String::new();
    write_canonical(&identity, &mut canonical);
    Some(canonical)
}

/// Writes one JSON value canonically: object keys sorted, arrays in order.
fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(entries) => {
            out.push('{');
            let mut keys: Vec<&String> = entries.keys().collect();
            // Keys are unique, so an unstable sort is still a total order and
            // costs no allocation beyond the list itself.
            keys.sort_unstable();
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(&entries[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// Fingerprints exactly what one call returned: its status, the text the Model
/// reads, and every picture's size and bytes.
///
/// A poll that reports new output, or a screenshot of a screen that changed,
/// produces a different fingerprint and so resets the streak. The full JPEG
/// bytes are hashed rather than their length, because the same screen read
/// twice may compress to the same size while showing different pixels.
fn result_fingerprint(status: ActionStatus, output_text: &str, pictures: &[Picture]) -> u64 {
    use std::hash::{Hash as _, Hasher as _};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let status = match status {
        ActionStatus::Succeeded => 0u8,
        ActionStatus::Failed => 1,
        ActionStatus::TimedOut => 2,
        ActionStatus::Unknown => 3,
    };
    status.hash(&mut hasher);
    output_text.hash(&mut hasher);
    pictures.len().hash(&mut hasher);
    for picture in pictures {
        picture.width.hash(&mut hasher);
        picture.height.hash(&mut hasher);
        picture.bytes.hash(&mut hasher);
    }
    hasher.finish()
}

/// Runs one Bot run to its end, or until an action waits for an approval.
pub async fn run<R, M, Rec>(
    runtime: &R,
    model: &M,
    recorder: &mut Rec,
    request: RunRequest,
) -> Result<RunOutcome, LoopError>
where
    R: Runtime + Sync,
    M: Model + Sync,
    Rec: Recorder + Send,
{
    let RunRequest {
        system,
        mut static_system_bytes,
        history,
        max_output,
        max_output_stated,
        context_window,
        thinking,
        continuation,
        resume,
        start_step,
        tools,
        observe_before_input,
        allow_silent,
        allow_empty,
        reads_images,
        native_web_search,
        long_run_checkpoint,
    } = request;
    // A load appends schemas to the run's tools; the earlier declarations
    // keep their order so the prompt prefix stays stable.
    let mut tools = tools;
    // A Run's web routing is re-planned before every step; the request's
    // initial plan is the first step's.
    let mut native_web_search = native_web_search;
    let mut messages = Vec::with_capacity(history.len() + 8);
    messages.push(Message::system(system));
    messages.extend(history);
    // A resumed run finishes the step that waited before it calls the Model,
    // and its usage starts from that step's reply.
    let mut resume = resume;
    let mut continuation = resume
        .as_ref()
        .and_then(|resume| resume.continuation.clone())
        .or(continuation);
    let first_step = resume.as_ref().map_or(start_step, |resume| resume.step);
    let mut usage = resume
        .as_ref()
        .map_or(Usage::default(), |resume| resume.usage);
    // The usage the Provider last reported for a plain step, with the message
    // prefix its request covered: the estimate then counts only what a later
    // request added. A compaction replaces the projection and drops it.
    let mut anchor: Option<Anchor> = None;
    // Each of a run's two compaction slots is spent at most once: the
    // pressure compaction at the threshold and the passive recovery from a
    // Provider's context-too-large refusal. One never spends the other.
    let mut compacted = false;
    let mut overflow_compacted = false;
    // A Run nudges a silent delivery reply at most once across all its steps:
    // if the Model responds to the nudge with a tool call and still chooses
    // `NO_REPLY` on a later step, it is taken at its word.
    let mut silent_nudged = false;
    // Truncated tool calls and empty truncated replies get bounded in-run
    // self-recovery retries so the Model can split large writes into chunks.
    let mut truncation_retries = 0u8;
    // How many in-flight Model attempts this Run has preempted before visible
    // text when a fresh user Steer arrived.
    let mut steer_preempts = 0u8;
    // Consecutive failures of one tool call feed a light convergence hint: the
    // next Model request reminds the Model once to stop repeating the call.
    let mut failure_streak = FailureStreak::default();
    // Repeated identical successes are the other way a Run can idle: the Model
    // already holds the answer and asks for it again. This streak owns that
    // rule, and shares only the thresholds and the reactions with the failures.
    let mut repeat_streak = RepeatStreak::default();
    // Each budget wrap-up stage fires at most once per Run so the prompt stays
    // calm and bounded: one reminder while approaching the ceiling, then one
    // final tool-free synthesis turn before the hard limit cuts off the Run.
    let mut budget_approach_nudged = false;
    let mut budget_wrap_up_used = false;
    // A run that resumes after a User held its screen observes the screen
    // before its first input action: the coordinates the old reply assumed
    // changed with the User's own work.
    let mut observe_before_input = observe_before_input;
    // Latches once a background `process_start` succeeds during this Run so
    // checkpoint reminders stay accurate even after mid-run compaction drops
    // earlier assistant tool calls from `messages`.
    let mut started_background_process = history_started_background_process(&messages);

    let mut step = first_step;
    loop {
        // A stop that landed before this step starts runs none of it.
        if recorder.cancelled().await {
            return Ok(RunOutcome::Cancelled);
        }
        // The Pod is handing this Run to a new owner: start no new step, and
        // leave the record as the new owner reads it. A stop above is still
        // the User's end; draining only parks the Run.
        if recorder.draining().await {
            return Ok(RunOutcome::Draining);
        }
        if let Some(outcome) = budget_outcome(recorder, usage).await {
            return Ok(outcome);
        }
        // The Space re-plans the web tools before every step, so a native
        // refusal or a client-search cooldown changes the next request instead
        // of leaving the whole Run without search and page reading.
        if let Some(plan) = recorder.web_search_plan().await? {
            apply_web_search_step_plan(&mut tools, &mut native_web_search, &plan);
        }
        let breaker_wrap_up =
            resume.is_none() && (failure_streak.is_tripped() || repeat_streak.is_tripped());
        // Only runs that have already completed at least one step enter
        // budget wrap-up: step 1 has not done any work to summarize yet.
        let (budget_wrap_up_kind, budget_hint) = if resume.is_none() && !breaker_wrap_up && step > 1
        {
            match recorder.budget_pressure().await {
                BudgetPressure::FinalWrapUp(kind) if !budget_wrap_up_used => {
                    budget_wrap_up_used = true;
                    budget_approach_nudged = true;
                    (
                        Some(kind),
                        Some(budget_final_wrap_up_hint(kind, long_run_checkpoint)),
                    )
                }
                BudgetPressure::Approaching(kind) if !budget_approach_nudged => {
                    budget_approach_nudged = true;
                    (
                        None,
                        Some(budget_approaching_hint(kind, long_run_checkpoint)),
                    )
                }
                _ => (None, None),
            }
        } else {
            (None, None)
        };
        let wrap_up_disable_tools = breaker_wrap_up || budget_wrap_up_kind.is_some();
        let PreparedStep {
            calls,
            reply_usage,
            from,
            approved,
            all_done,
            handoff,
            resumed_skips,
            replayed_observed,
            web_activities,
        } = match resume.take() {
            // The reply was recorded before the run waited, so it is not
            // recorded again; its finished calls already have their results.
            Some(resume) => {
                let prepared = prepare_resume(resume, &tools, &mut messages)?;
                if !started_background_process {
                    started_background_process = history_started_background_process(&messages);
                }
                prepared
            }
            None => {
                let step_web_search = if wrap_up_disable_tools {
                    None
                } else {
                    native_web_search
                };
                let config = RequestConfig {
                    step,
                    tools: &tools,
                    max_output,
                    max_output_stated,
                    context_window,
                    thinking,
                    allow_empty,
                    allow_silent,
                    reads_images,
                    disable_tools: wrap_up_disable_tools,
                    native_web_search: step_web_search,
                    long_run_checkpoint,
                    started_background_process,
                    budget_hint,
                };
                let state = RequestState {
                    messages: &mut messages,
                    static_system_bytes: &mut static_system_bytes,
                    usage: &mut usage,
                    anchor: &mut anchor,
                    compacted: &mut compacted,
                    overflow_compacted: &mut overflow_compacted,
                    silent_nudged: &mut silent_nudged,
                    truncation_retries: &mut truncation_retries,
                    steer_preempts: &mut steer_preempts,
                    continuation: &mut continuation,
                    failure: &mut failure_streak,
                    repeat: &mut repeat_streak,
                };
                match request_step(runtime, model, recorder, config, state).await? {
                    RequestStep::Finished(outcome) => return Ok(outcome),
                    RequestStep::Ready(prepared) => prepared,
                }
            }
        };
        let tool_calls = calls.len() as u32;
        // The calls the step did not run, and the text the Model read instead.
        // The record keeps them with the completed step so a replay reads the
        // same conversation without an action that never ran. A resume keeps
        // the skips an earlier wait of the same step already recorded.
        let mut skipped: Vec<neha::record::SkippedCall> = resumed_skips;
        if wrap_up_disable_tools {
            // Tools were disabled for this final wrap-up turn, yet the Model
            // emitted tool calls instead of text. Skip every call without
            // running it, commit the step, and stop the run cleanly.
            for (index, call) in calls.into_iter().enumerate() {
                let text = call.recorded.refused.unwrap_or_else(|| {
                    if failure_streak.is_tripped() {
                        // The failure breaker's own sentence stays exactly as it
                        // was: a Model that batched the same failing call again
                        // reads the wording its record already promises.
                        BREAKER_BATCH_REFUSAL.to_owned()
                    } else {
                        WRAP_UP_TOOLS_DISABLED.to_owned()
                    }
                });
                skipped.push(neha::record::SkippedCall {
                    call: call.recorded.call,
                    text,
                    index: Some(index as u32),
                });
            }
            recorder
                .step(step, reply_usage, tool_calls, skipped, web_activities)
                .await?;
            if let Some(kind) = budget_wrap_up_kind {
                if let Some(outcome) = budget_outcome(recorder, usage).await {
                    return Ok(outcome);
                }
                let text = match kind {
                    BudgetKind::Actions => {
                        "I stopped this run at its next safe point because it reached its Action limit."
                    }
                    BudgetKind::WallClock => {
                        "I stopped this run at its next safe point because it reached its wall-clock limit."
                    }
                };
                return Ok(RunOutcome::Reply {
                    text: text.to_owned(),
                    usage,
                    succeeded: false,
                    error_code: Some(neha::model::RunFailureCode::BudgetExceeded),
                    error: None,
                });
            }
            // Which streak tripped decides the wording: a Run that stopped on
            // repeated failures and one that stopped on repeated identical
            // successes are different stories for the User.
            let text = failure_streak
                .tripped_signature()
                .map(repeated_failure_stop_reply)
                .or_else(|| repeat_streak.tripped_key().map(repeated_success_stop_reply))
                .unwrap_or_else(|| {
                    "I stopped after repeating the same failing tool call.".to_owned()
                });
            return Ok(RunOutcome::Reply {
                text,
                usage,
                succeeded: false,
                error_code: None,
                error: None,
            });
        }
        // The observation a handoff resume needs covers this whole reply: the
        // Model decided before it could see the picture, so an input action it
        // asks for in the same reply is refused even after the screenshot. The
        // guard clears for the next Model decision only, and only once the
        // built-in screenshot succeeded and its picture reached the record.
        let observing = observe_before_input;
        let mut observed = replayed_observed;
        // Usage the calls this step serves carry themselves, such as the
        // Space-served `web_search` requests. It joins the reply's usage in
        // the recorded step and the run's usage; a replayed call is never
        // served, so a resume counts it nothing.
        let mut step_tool_usage = Usage::default();
        // A recovered step whose calls all have their recorded results has no
        // action left to run; record the step and continue with the next one.
        if !(all_done && from >= calls.len()) {
            for (index, call) in calls.into_iter().enumerate().skip(from) {
                // A drain lets the Action already in flight finish, but not
                // the next one: the reply and every finished Action stay in
                // the record, and the new owner resumes at this call.
                if recorder.draining().await {
                    return Ok(RunOutcome::Draining);
                }
                // A memory call never asks, starts no action, and never
                // reaches the Computer: its entry is what the record keeps.
                // A server's tool may share a built-in name, and the record
                // keeps its server, so only a call with no server is the
                // loop's own.
                if call.recorded.server.is_none() && tools::is_memory(&call.recorded.tool) {
                    if call.recorded.refused.is_none()
                        && let Some(text) = breaker_refusal(
                            &failure_streak,
                            &repeat_streak,
                            &call.recorded.tool,
                            false,
                            &call.recorded.arguments,
                        )
                    {
                        skipped.push(neha::record::SkippedCall {
                            call: call.recorded.call.clone(),
                            text: text.clone(),
                            index: Some(index as u32),
                        });
                        messages.push(Message::tool_result(call.recorded.call, text));
                        continue;
                    }
                    // An answer the User already gave resumes the same call
                    // without its internal write asking again.
                    let approved_here = index == from && approved.is_some();
                    if !approved_here {
                        let action = Id::new();
                        match recorder
                            .memory_approval(step, &call.recorded, action, &skipped, handoff)
                            .await?
                        {
                            Authorization::Allow(_) => {}
                            Authorization::Refuse(reason) => {
                                failure_streak.observe(
                                    &call.recorded.tool,
                                    &call.recorded.arguments,
                                    ActionStatus::Failed,
                                );
                                if !repeat_streak.is_tripped() {
                                    repeat_streak.clear();
                                }
                                let output = recorder
                                    .memory_refused(step, &call.recorded, reason)
                                    .await?;
                                messages
                                    .push(Message::tool_result(call.recorded.call, output.text));
                                continue;
                            }
                            Authorization::Wait(_) => {
                                let recorded = call.recorded;
                                return Ok(RunOutcome::Waiting {
                                    waiting: Waiting::Approval(WaitingApproval {
                                        step,
                                        index: index as u32,
                                        call: recorded.call,
                                        tool: recorded.tool,
                                        arguments: recorded.arguments,
                                        action,
                                    }),
                                });
                            }
                        }
                    }
                    let output = memory_result(recorder, step, &call).await?;
                    if call.parsed.is_ok() {
                        failure_streak.observe(
                            &call.recorded.tool,
                            &call.recorded.arguments,
                            ActionStatus::Succeeded,
                        );
                    }
                    observe_record_success(&mut repeat_streak, &call, step, &output.text);
                    messages.push(Message::tool_result(call.recorded.call, output.text));
                    continue;
                }
                // A plan write is a record operation too: it asks nothing,
                // starts no action, and records the whole list.
                if call.recorded.server.is_none() && tools::is_plan(&call.recorded.tool) {
                    let output = plan_result(recorder, step, &call).await?;
                    observe_record_success(&mut repeat_streak, &call, step, &output.text);
                    messages.push(Message::tool_result(call.recorded.call, output.text));
                    continue;
                }
                // A Subagent call is a record operation: it spawns, lists, or
                // stops a child conversation without reaching the Computer.
                if call.recorded.server.is_none() && tools::is_subagent(&call.recorded.tool) {
                    let output = subagent_result(recorder, step, &call).await?;
                    observe_record_success(&mut repeat_streak, &call, step, &output.text);
                    messages.push(Message::tool_result(call.recorded.call, output.text));
                    continue;
                }
                // A Vault call is the Space's own record operation: it asks
                // no approval, starts no action, and never reaches the
                // Computer. A credential request the User has to answer ends
                // the run here; a recorded answer continues the step. The
                // recorder is asked even for a call whose arguments failed to
                // parse: the Space answers the refusal.
                if call.recorded.server.is_none() && tools::is_credential(&call.recorded.tool) {
                    match recorder.vault(step, &call.recorded).await? {
                        VaultAnswer::Answered(text) => {
                            observe_record_success(&mut repeat_streak, &call, step, &text);
                            messages.push(Message::tool_result(call.recorded.call, text));
                            continue;
                        }
                        VaultAnswer::Wait => {
                            let recorded = call.recorded;
                            return Ok(RunOutcome::Waiting {
                                waiting: Waiting::Credential(WaitingCredential {
                                    step,
                                    index: index as u32,
                                    call: recorded.call,
                                    tool: recorded.tool,
                                    arguments: recorded.arguments,
                                }),
                            });
                        }
                    }
                }
                // A Question is a Space record operation like a Vault call:
                // it starts no Computer action and asks no approval. The Bot
                // Message and Card commit with the request, and the run waits
                // until the acting User answers, skips, or it expires.
                if call.recorded.server.is_none() && tools::is_question(&call.recorded.tool) {
                    if call.recorded.refused.is_none()
                        && let Some(text) = breaker_refusal(
                            &failure_streak,
                            &repeat_streak,
                            &call.recorded.tool,
                            false,
                            &call.recorded.arguments,
                        )
                    {
                        skipped.push(neha::record::SkippedCall {
                            call: call.recorded.call.clone(),
                            text: text.clone(),
                            index: Some(index as u32),
                        });
                        messages.push(Message::tool_result(call.recorded.call, text));
                        continue;
                    }
                    match recorder.question(step, &call.recorded).await? {
                        QuestionAnswer::Answered(text) => {
                            failure_streak.observe(
                                &call.recorded.tool,
                                &call.recorded.arguments,
                                ActionStatus::Succeeded,
                            );
                            observe_record_success(&mut repeat_streak, &call, step, &text);
                            messages.push(Message::tool_result(call.recorded.call, text));
                            continue;
                        }
                        QuestionAnswer::Refused(text) => {
                            failure_streak.observe(
                                &call.recorded.tool,
                                &call.recorded.arguments,
                                ActionStatus::Failed,
                            );
                            if !repeat_streak.is_tripped() {
                                repeat_streak.clear();
                            }
                            skipped.push(neha::record::SkippedCall {
                                call: call.recorded.call.clone(),
                                text: text.clone(),
                                index: Some(index as u32),
                            });
                            messages.push(Message::tool_result(call.recorded.call, text));
                            continue;
                        }
                        QuestionAnswer::Wait => {
                            let recorded = call.recorded;
                            return Ok(RunOutcome::Waiting {
                                waiting: Waiting::Question(WaitingQuestion {
                                    step,
                                    index: index as u32,
                                    call: recorded.call,
                                    tool: recorded.tool,
                                    arguments: recorded.arguments,
                                }),
                            });
                        }
                    }
                }
                // Loading tool schemas is a record operation like a memory
                // write: it asks no approval and starts no action. The
                // loaded schemas append to the run's tools, never reorder
                // them, and the same call answers from the record on replay.
                // A call whose arguments failed to parse falls through and is
                // recorded as the failed action it is.
                if call.recorded.server.is_none()
                    && tools::is_load_tools(&call.recorded.tool)
                    && let Ok(tools::Call::Space(tools::SpaceCall::LoadTools(request))) =
                        &call.parsed
                {
                    let loaded = recorder
                        .load_tools(step, &call.recorded, request, &tools)
                        .await?;
                    observe_record_success(&mut repeat_streak, &call, step, &loaded.text);
                    messages.push(Message::tool_result(call.recorded.call, loaded.text));
                    for tool in loaded.tools {
                        if !tools.iter().any(|offered| offered.name == tool.name) {
                            tools.push(tool);
                        }
                    }
                    continue;
                }
                // The action the User approved runs under its recorded identifier
                // and is not asked for again, even when a tool it needed is no
                // longer offered: the card, the action's start, and its result
                // must name one action. A call the record itself refused was
                // never approved, so it takes no identifier.
                let action = if index == from && call.recorded.refused.is_none() {
                    approved
                } else {
                    None
                };
                let approved_here = action.is_some();
                let action = action.unwrap_or_else(Id::new);
                // A step resumed after a handoff does not run the Computer
                // calls its reply made before the User took the screen: the
                // User changed what is on it, so the run reads the screen
                // again and decides anew. The call is recorded as skipped,
                // never as an action that ran.
                if handoff && call.recorded.refused.is_none() && runs_on_computer(&call.parsed) {
                    skipped.push(neha::record::SkippedCall {
                        call: call.recorded.call.clone(),
                        text: HANDOFF_SKIPPED.to_owned(),
                        index: Some(index as u32),
                    });
                    messages.push(Message::tool_result(
                        call.recorded.call,
                        HANDOFF_SKIPPED.to_owned(),
                    ));
                    continue;
                }
                // The first Computer action after a handoff observes the
                // Home screen: an input action on Home cannot run on what the
                // User left behind. Calls targeting a granted Local Computer
                // do not touch Home's screen and are not blocked by it.
                let on_home_screen =
                    runtime.targets_home_screen(&call.recorded.tool, &call.recorded.arguments);
                if observing
                    && on_home_screen
                    && call.recorded.refused.is_none()
                    && refuses_before_observation(&call.parsed)
                {
                    skipped.push(neha::record::SkippedCall {
                        call: call.recorded.call.clone(),
                        text: HANDOFF_INPUT_REFUSED.to_owned(),
                        index: Some(index as u32),
                    });
                    messages.push(Message::tool_result(
                        call.recorded.call,
                        HANDOFF_INPUT_REFUSED.to_owned(),
                    ));
                    continue;
                }
                // Once either circuit breaker has tripped earlier in this same
                // step, skip any remaining batched calls targeting the call it
                // tripped on, before approval or action recording. The sentence
                // names which streak tripped: a call that kept succeeding was
                // not a failure, and telling the Model it was invents one.
                if call.recorded.refused.is_none()
                    && let Some(text) = breaker_refusal(
                        &failure_streak,
                        &repeat_streak,
                        &call.recorded.tool,
                        is_mcp_call(call.recorded.server, None, &call.parsed),
                        &call.recorded.arguments,
                    )
                {
                    skipped.push(neha::record::SkippedCall {
                        call: call.recorded.call.clone(),
                        text: text.clone(),
                        index: Some(index as u32),
                    });
                    messages.push(Message::tool_result(call.recorded.call, text));
                    continue;
                }
                // A reply may ask for more Actions than the Run has left, or
                // the wall-clock deadline may pass while the Model or an
                // earlier Action is in flight. Check again at every dispatch:
                // the step-top check alone would let the rest of this reply
                // run past the budget.
                if let Some(outcome) = budget_outcome(recorder, usage + step_tool_usage).await {
                    return Ok(outcome);
                }
                // A run stands aside before its next Computer action: the
                // action runs nothing and is recorded neither as started nor
                // as finished, so the resumed run meets it as new work. The
                // check runs at every dispatch, an approved or Vault-answered
                // call's resume included: a screen that changed hands while
                // the call waited is just as stale. It comes before the
                // approval card, because an action the Bot will not run needs
                // no card. A skill script is a Computer action too, even
                // though the Space delivers it: it waits for a held screen
                // like every other action on the Computer.
                let screen_input = (tools::is_screen(&call.recorded.tool) && on_home_screen)
                    .then(|| screen_input(&call.parsed));
                if call.recorded.refused.is_none()
                    && runs_on_computer(&call.parsed)
                    && let Some(reason) = runtime.yield_point(screen_input).await
                {
                    // The User answered while the screen was held, so the
                    // reply the approved call belongs to was made before the
                    // handoff: the call never runs. The wait records it as
                    // skipped, so the resume takes the handoff path and the
                    // approval cannot select the old action again.
                    if approved_here {
                        skipped.push(neha::record::SkippedCall {
                            call: call.recorded.call.clone(),
                            text: HANDOFF_SKIPPED.to_owned(),
                            index: Some(index as u32),
                        });
                    }
                    return Ok(RunOutcome::StandingAside { reason, skipped });
                }
                // A refused call runs nothing and asks nobody; every call that
                // can run asks, a File move included. An action the User
                // already answered runs under its identifier without a second
                // card, and the Space resolves the identity it recorded, but
                // only while the run still offers its tool (or the recorded
                // retired name resumes under the current tool family).
                let mut dispatched = Dispatched::default();
                let mut refused = None;
                if approved_here {
                    // The answer is a decision about this call; a tool the run
                    // no longer offers cannot run under it, and recording a
                    // refused call credits no first run.
                    if recorded_tool_offered(&call.recorded.tool, &tools) {
                        match Box::pin(recorder.authorized_action(action, &call.recorded)).await? {
                            Authorization::Allow(answered) => dispatched = answered,
                            Authorization::Refuse(reason) => refused = Some(reason),
                            // An answered call cannot ask again: a record that
                            // says otherwise is not one this loop can replay.
                            Authorization::Wait(_) => {
                                return Err(LoopError::Record(
                                    "an answered call asked again".to_owned(),
                                ));
                            }
                        }
                    } else {
                        refused = Some(format!(
                            "the tool {:?} is not offered to this run",
                            call.recorded.tool
                        ));
                    }
                } else if call.parsed.is_ok() {
                    match Box::pin(recorder.approve(
                        step,
                        &call.recorded,
                        action,
                        &skipped,
                        handoff,
                    ))
                    .await?
                    {
                        Authorization::Wait(_) => {
                            let recorded = call.recorded;
                            return Ok(RunOutcome::Waiting {
                                waiting: Waiting::Approval(WaitingApproval {
                                    step,
                                    index: index as u32,
                                    call: recorded.call,
                                    tool: recorded.tool,
                                    arguments: recorded.arguments,
                                    action,
                                }),
                            });
                        }
                        Authorization::Refuse(reason) => refused = Some(reason),
                        Authorization::Allow(identity) => dispatched = identity,
                    }
                }
                // The approval gate may have waited on Auto review, a
                // first-use claim, or the record. A Pod that began draining
                // meanwhile starts no Action: the reply and every finished
                // call stay recorded for the new owner to resume.
                if recorder.draining().await {
                    return Ok(RunOutcome::Draining);
                }
                // Approval and screen-yield checks can wait. Recheck the
                // deadline after authorization and before the Action starts.
                if let Some(outcome) = budget_outcome(recorder, usage + step_tool_usage).await {
                    return Ok(outcome);
                }
                let effective_arguments = dispatched
                    .effective_arguments
                    .as_ref()
                    .unwrap_or(&call.recorded.arguments)
                    .clone();
                let mut effective_parsed = if let Some(edited) =
                    dispatched.effective_arguments.as_ref()
                {
                    match &call.parsed {
                        Ok(tools::Call::Space(tools::SpaceCall::InvokeMcp(inv))) => {
                            Ok(tools::Call::Space(tools::SpaceCall::InvokeMcp(
                                tools::CallMcpToolCall {
                                    tool: inv.tool.clone(),
                                    arguments: edited.clone(),
                                },
                            )))
                        }
                        _ => tools::parse(&call.recorded.tool, &effective_arguments.to_string()),
                    }
                } else {
                    call.parsed.clone()
                };
                if let Ok(parsed) = effective_parsed.as_mut() {
                    parsed.bind_call_id(&call.recorded.call);
                }
                // An approved `call_mcp_tool` call records the unwrapped target
                // MCP tool's arguments on `ActionStarted`, matching direct MCP
                // calls and approval cards. A refused gateway call has no
                // dispatched MCP identity and records its raw wrapper arguments.
                let started_arguments = match (&dispatched.mcp, &effective_parsed) {
                    (Some(_), Ok(tools::Call::Space(tools::SpaceCall::InvokeMcp(inv)))) => {
                        inv.arguments.clone()
                    }
                    _ => effective_arguments.clone(),
                };
                recorder
                    .action_started(
                        step,
                        action,
                        call.recorded.tool.clone(),
                        started_arguments,
                        &dispatched,
                        &skipped,
                    )
                    .await?;
                // An answer names one kind of action. If the record's call is
                // not that kind, nothing runs: a built-in tool must never run
                // under a server's or a script's answer.
                let mismatch = match (dispatched.script.is_some(), dispatched.mcp.is_some()) {
                    (true, _) => !matches!(
                        effective_parsed,
                        Ok(tools::Call::Space(tools::SpaceCall::Script { .. }))
                    ),
                    (_, true) => !matches!(
                        effective_parsed,
                        Ok(tools::Call::Space(
                            tools::SpaceCall::Mcp { .. } | tools::SpaceCall::InvokeMcp(_)
                        ))
                    ),
                    (false, false) => false,
                };
                // Pictures the action made reach the record beside its result
                // and the next request beside the same result. A screen read
                // makes one; a document render may make several.
                let mut pictures: Vec<Picture> = Vec::new();
                // A call the Space served may ask the run to wait: its result
                // is recorded like any action's, and the run ends after it.
                let mut aside = None;
                // Whether the call reached the Computer or the Space's server
                // runtime. A call refused before that never feeds the streak.
                let mut ran = false;
                let mcp_call =
                    is_mcp_call(call.recorded.server, Some(&dispatched), &effective_parsed);
                let breaker_refused = breaker_refusal(
                    &failure_streak,
                    &repeat_streak,
                    &call.recorded.tool,
                    mcp_call,
                    &effective_arguments,
                );
                let result = match (refused.or(breaker_refused), mismatch, effective_parsed) {
                    (Some(reason), _, _) => ActionResult::failed(reason),
                    (None, true, _) => ActionResult::failed(
                        "the recorded action is not the one the answer names, so it did not run",
                    ),
                    (None, false, Ok(tools::Call::Computer(computer_action))) => {
                        ran = true;
                        let result = runtime
                            .execute_on(dispatched.computer, computer_action)
                            .await;
                        pictures = runtime.take_pictures();
                        result
                    }
                    (None, false, Ok(tools::Call::Process(process_call))) => {
                        ran = true;
                        let is_background_start = matches!(
                            &process_call,
                            neha::computer::ProcessCall::Start {
                                background: true,
                                ..
                            }
                        );
                        let result = runtime.process_on(dispatched.computer, process_call).await;
                        if is_background_start && result.status == ActionStatus::Succeeded {
                            started_background_process = true;
                        }
                        result
                    }
                    (None, false, Ok(tools::Call::Space(space_call))) => {
                        ran = true;
                        // A screen_act batch takes its trailing picture through
                        // the same runtime slot a plain screenshot uses; a
                        // Computer MCP result may return an inline picture the
                        // same way. The Model reads it beside the result.
                        let takes_picture = matches!(
                            &space_call,
                            tools::SpaceCall::ScreenAct(_)
                                | tools::SpaceCall::Mcp { .. }
                                | tools::SpaceCall::InvokeMcp(_)
                        );
                        let result = Box::pin(runtime.serve_on_approved(
                            dispatched.computer,
                            dispatched.approved_http_origin.as_deref(),
                            action,
                            space_call,
                        ))
                        .await?;
                        aside = runtime.standing_aside();
                        if takes_picture {
                            pictures = runtime.take_pictures();
                        }
                        result
                    }
                    (None, false, Ok(tools::Call::Memory(_))) => {
                        ActionResult::failed("a memory tool is not a Computer action")
                    }
                    (None, false, Ok(tools::Call::Plan(_))) => {
                        ActionResult::failed("a plan tool is not a Computer action")
                    }
                    (None, false, Ok(tools::Call::Subagent(_))) => {
                        ActionResult::failed("a Subagent tool is not a Computer action")
                    }
                    (None, false, Ok(tools::Call::Vault(_))) => {
                        ActionResult::failed("a Vault tool is not a Computer action")
                    }
                    (None, false, Ok(tools::Call::Question(_))) => {
                        ActionResult::failed("a Question is not a Computer action")
                    }
                    (None, false, Err(error)) => ActionResult::failed(error),
                };
                // A call the Space served carries its own billable usage. Add
                // it before the early exits below so a run that stops on the
                // result still reports what the step spent.
                step_tool_usage += *result.usage;
                // Only an action that actually ran feeds the failure streak: a
                // call refused by approval or by parsing is not a tool failure,
                // and a success clears the streak. The third consecutive failure
                // queues a convergence hint for the next Model request.
                if ran {
                    failure_streak.observe(
                        &call.recorded.tool,
                        &effective_arguments,
                        result.status,
                    );
                    // The other way a Run idles: a call that keeps succeeding
                    // with exactly the result the Model already read. It is a
                    // separate streak because a success here is what clears the
                    // failure one, and the two must not erase each other.
                    repeat_streak.observe_success(
                        &call.recorded.tool,
                        mcp_call,
                        &effective_arguments,
                        step,
                        result.status,
                        &result.output.text,
                        &pictures,
                    );
                }
                let observation = tools::observes_screen_result(
                    &call.recorded.tool,
                    &effective_arguments,
                    !pictures.is_empty(),
                );
                let clears_observation = tools::clears_observation(&call.recorded.tool);
                let result = result.sanitize_nul();
                recorder
                    .action_finished(
                        step,
                        action,
                        call.recorded.tool,
                        result.status,
                        result.output.clone(),
                        result.error.clone(),
                        pictures.first().cloned(),
                        &skipped,
                    )
                    .await?;
                // A successful screenshot of the built-in tool, with the
                // picture the record keeps, is the observation the handoff
                // resume asked for. It clears the guard for the next Model
                // decision, not for this reply's remaining calls.
                //
                // The loop's own history keeps the picture whichever Model it
                // serves: a handoff, a later vision Model, and a replayed step
                // all read it. A request for a Model that reads no images drops
                // the pixels in the projection, which also tells that Model the
                // picture was omitted (see `project_for_model`).
                messages.push(Message::tool_result_with_pictures(
                    call.recorded.call,
                    tool_result_text(&result),
                    pictures,
                ));
                if dispatched.computer.is_none()
                    && observation
                    && call.recorded.server.is_none()
                    && clears_observation
                    && result.status == ActionStatus::Succeeded
                {
                    observed = true;
                }
                // The answered call is in the record; the run ends before it
                // runs anything after it, and the resume replays its answer.
                if let Some(reason) = aside {
                    return Ok(RunOutcome::StandingAside { reason, skipped });
                }
                if result.status == ActionStatus::Unknown {
                    // The action's result never returned. The record says unknown,
                    // and the run ends here instead of resuming it blindly.
                    return Ok(RunOutcome::Reply {
                        text: "I lost my Computer before the action returned.".to_owned(),
                        usage: usage + step_tool_usage,
                        succeeded: false,
                        error_code: None,
                        error: None,
                    });
                }
            }
        }
        // The guard clears now, for the Model's next decision: the picture
        // the reply was made without is in the record, and that decision can
        // act on it.
        if observing && observed {
            observe_before_input = false;
        }
        // A step completes only after all of its actions were recorded.
        recorder
            .step(
                step,
                reply_usage + step_tool_usage,
                tool_calls,
                skipped,
                web_activities,
            )
            .await?;
        usage += step_tool_usage;
        step = step
            .checked_add(1)
            .expect("a run cannot take u32::MAX steps");
    }
}

fn budget_approaching_hint(kind: BudgetKind, long_run_checkpoint: LongRunCheckpoint) -> String {
    let limit = match kind {
        BudgetKind::Actions => "action",
        BudgetKind::WallClock => "time",
    };
    if long_run_checkpoint == LongRunCheckpoint::Subagent {
        return format!(
            "This Subagent Run is approaching its single-run {limit} limit. Do not start new \
             long-running commands or investigations. If you have an active foreground process \
             (such as a coding agent), read its current status first and record the session ID, \
             worktree, and what is done and still left, then converge on a concise handoff to \
             the parent Bot with what you have already gathered. This is a temporary runtime \
             reminder for this turn only; do not save it to Memory or Skills."
        );
    }
    format!(
        "This Run is approaching its single-run {limit} limit. Stop expanding searches or \
         starting new investigations, and start converging on a clear final answer with what \
         you have already gathered. This is a temporary runtime reminder for this turn only; \
         do not save it to Memory or Skills."
    )
}

fn budget_final_wrap_up_hint(kind: BudgetKind, long_run_checkpoint: LongRunCheckpoint) -> String {
    let limit = match kind {
        BudgetKind::Actions => "action",
        BudgetKind::WallClock => "time",
    };
    if long_run_checkpoint == LongRunCheckpoint::Subagent {
        return format!(
            "This Subagent Run is about to reach its single-run {limit} limit, so tools are \
             disabled for this final reply. Start with `Status: partial` and deliver a structured \
             handoff to the parent Bot: what is done, deliverable paths, any external session \
             coordinates (session ID, worktree, process), and what remains so the parent Bot can \
             continue with `subagent_send`. This is a temporary runtime reminder for this turn \
             only; do not save it to Memory or Skills."
        );
    }
    format!(
        "This Run is about to reach its single-run {limit} limit, so tools are disabled for \
         this final reply. Deliver a clear, useful summary of everything you have gathered and \
         completed so far, and briefly note anything left unfinished so the User can continue \
         if needed. This is a temporary runtime reminder for this turn only; do not save it \
         to Memory or Skills."
    )
}

/// Feeds one answered record tool call to the repeat streak.
///
/// A record tool has no [`ActionResult`]: its answer is the text it puts in the
/// Model's conversation, so the caller passes that text as the result. A call
/// whose arguments failed to parse is answered with a refusal rather than with
/// the tool's own result, and a refusal is not a success to count.
fn observe_record_success(repeat: &mut RepeatStreak, call: &StepCall, step: u32, text: &str) {
    if call.parsed.is_err() {
        return;
    }
    repeat.observe_success(
        &call.recorded.tool,
        is_mcp_call(call.recorded.server, None, &call.parsed),
        &call.recorded.arguments,
        step,
        ActionStatus::Succeeded,
        text,
        &[],
    );
}

/// Runs one memory call and returns what the Model reads.
///
/// A call the loop refused never runs, but its refusal is still a memory tool
/// result: the recorder keeps it, and a replay returns the recorded answer.
async fn memory_result<Rec>(
    recorder: &mut Rec,
    step: u32,
    call: &StepCall,
) -> Result<ToolOutput, LoopError>
where
    Rec: Recorder + Send,
{
    match &call.parsed {
        Ok(tools::Call::Memory(request)) => recorder.memory(step, &call.recorded, request).await,
        Ok(tools::Call::Computer(_)) => Err(LoopError::Resume(
            "a Computer action was given to the memory recorder".to_owned(),
        )),
        Ok(tools::Call::Process(_)) => Err(LoopError::Resume(
            "a process call was given to the memory recorder".to_owned(),
        )),
        Ok(tools::Call::Space(_)) => Err(LoopError::Resume(
            "a Space tool was given to the memory recorder".to_owned(),
        )),
        Ok(tools::Call::Plan(_)) => Err(LoopError::Resume(
            "a plan call was given to the memory recorder".to_owned(),
        )),
        Ok(tools::Call::Subagent(_)) => Err(LoopError::Resume(
            "a Subagent call was given to the memory recorder".to_owned(),
        )),
        Ok(tools::Call::Vault(_)) => Err(LoopError::Resume(
            "a Vault call was given to the memory recorder".to_owned(),
        )),
        Ok(tools::Call::Question(_)) => Err(LoopError::Resume(
            "a Question was given to the memory recorder".to_owned(),
        )),
        // A refusal is a memory tool result: the record keeps it, and a replay
        // returns it instead of refusing again.
        Err(refusal) => {
            recorder
                .memory_refused(step, &call.recorded, refusal.clone())
                .await
        }
    }
}

/// Answers one plan tool call.
///
/// A refused plan call records no plan: the refusal is the tool result the
/// Model reads, and a replay returns the refusal the reply kept.
async fn plan_result<Rec>(
    recorder: &mut Rec,
    step: u32,
    call: &StepCall,
) -> Result<ToolOutput, LoopError>
where
    Rec: Recorder + Send,
{
    match &call.parsed {
        Ok(tools::Call::Plan(request)) => recorder.plan(step, &call.recorded, request).await,
        Ok(_) => Err(LoopError::Resume(
            "a plan call asked for something else".to_owned(),
        )),
        Err(refusal) => Ok(ToolOutput::full(refusal.clone())),
    }
}

/// Answers one Subagent tool call.
///
/// A refused call records nothing: the refusal is the tool result the Model
/// reads, and a replay returns what the reply kept.
async fn subagent_result<Rec>(
    recorder: &mut Rec,
    step: u32,
    call: &StepCall,
) -> Result<ToolOutput, LoopError>
where
    Rec: Recorder + Send,
{
    match &call.parsed {
        Ok(tools::Call::Subagent(request)) => {
            recorder.subagent(step, &call.recorded, request).await
        }
        Ok(_) => Err(LoopError::Resume(
            "a Subagent call asked for something else".to_owned(),
        )),
        Err(refusal) => Ok(ToolOutput::full(refusal.clone())),
    }
}

/// Returns whether `messages` already record a succeeded background
/// `process_start` call (used to seed Run-scoped state on resume).
///
/// Reuses [`tools::parse`] for the single authoritative `background` inference
/// rule and requires the matching tool result to carry a `ProcessReply` JSON
/// `session` id so refused, invalid, or failed starts do not latch.
fn history_started_background_process(messages: &[Message]) -> bool {
    let mut succeeded_sessions = std::collections::HashSet::new();
    for message in messages {
        if message.role != crate::model::Role::Tool {
            continue;
        }
        let Some(call_id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some(content) = message.content.as_deref() else {
            continue;
        };
        let succeeded = serde_json::from_str::<Value>(content).is_ok_and(|value| {
            value
                .get("session")
                .and_then(Value::as_str)
                .is_some_and(|session| !session.is_empty())
        });
        if succeeded {
            succeeded_sessions.insert(call_id);
        }
    }
    if succeeded_sessions.is_empty() {
        return false;
    }
    messages.iter().any(|message| {
        message.role == crate::model::Role::Assistant
            && message.tool_calls.iter().any(|call| {
                call.name == neha::tool::PROCESS_START
                    && succeeded_sessions.contains(call.id.as_str())
                    && matches!(
                        tools::parse(neha::tool::PROCESS_START, &call.arguments),
                        Ok(tools::Call::Process(neha::computer::ProcessCall::Start {
                            background: true,
                            ..
                        }))
                    )
            })
    })
}

fn tool_result_text(result: &ActionResult) -> String {
    match result.status {
        ActionStatus::Succeeded => result.output.text.clone(),
        ActionStatus::Failed | ActionStatus::TimedOut | ActionStatus::Unknown => {
            let reason = result
                .error
                .clone()
                .unwrap_or_else(|| "the action failed".to_owned());
            // A failed action already puts its reason in its output; repeating
            // it wastes the Model's context on every refused call.
            if result.output.text.trim() == reason.trim() {
                reason
            } else {
                format!("{reason}\n{}", result.output.text)
            }
        }
    }
}

/// Why a run cannot continue.
#[derive(Debug, Error)]
pub enum LoopError {
    /// The acting User stopped the run, so the event it would have written
    /// must not be recorded.
    #[error("the run was stopped")]
    Cancelled,
    /// The Pod owning this Run began draining before a call could start.
    ///
    /// Nothing is recorded: the Run keeps its place in the record, and its new
    /// owner resumes from this call without a cancel or failure event.
    #[error("the Space is draining")]
    Draining,
    /// The record could not hold an event.
    #[error("the record failed: {0}")]
    Record(String),
    /// Two calls of a step answer under one tool-call identifier.
    #[error("two calls of the step share the tool-call identifier {0}")]
    RepeatedCall(String),
    /// The record does not line up with the step it resumes.
    #[error("the resumed step does not line up with the record: {0}")]
    Resume(String),
    /// The Space refused to continue the Run, and the text is the whole
    /// explanation.
    ///
    /// A refusal is not a failed Action: the same reason holds for every
    /// later step (a drained Computer, a paused Deployment, or an exhausted
    /// credit), so the Run ends instead of retrying the work the Space just
    /// refused.
    #[error("{0}")]
    Refused(String),
}

#[cfg(test)]
mod tests;
