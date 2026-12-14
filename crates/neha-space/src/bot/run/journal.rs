//! Records one Run's steps, actions, approvals, and tool answers.
//!
//! The recorder owns the write timing around the Model loop: approval and Rule
//! decisions, action start and result events, Cards, Memory, Vault, and Question
//! answers. The Model execution loop and queue-side lifecycle stay outside it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::memory::MemoryKind;
use neha::record::{
    ActionStatus as RecordedActionStatus, ApprovalReason, Author, CardData, Caution, Compacted,
    Event, EventDraft, EventKind, MemoryAnswered, QUESTION_CARD_KIND, QuestionRequested,
    RuleEffect, RunFinished, RunPlanned,
};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha::vault::{
    VaultKind, VaultSchema, VaultTemplate, check_hint, check_kind_usable, check_label, check_name,
    entry_variables, secret_variable,
};
use neha_computer::{ActionStatus, Picture, ToolOutput};
use neha_loop::Recorder;
use neha_loop::model::{Message as LoopMessage, ReasoningCapture, Role as LoopRole};
use neha_loop::tools::{
    ListedCredential, LoadMcpToolsCall, MemoryCall, PlanCall, SubagentCall, granted_output,
};
use neha_loop::{
    BudgetExceeded, Decision, LoadedMcpTools, LoopError, QuestionAnswer, RecordedCall as LoopCall,
    VaultAnswer,
};
use serde_json::{Value, json};

use crate::blobs::Blobs;
use crate::bot::approval::{
    cautions_for_call, decisive_rule, mcp_tool_is_read_only, rule_matches_at_for, rule_specificity,
    sanitize_text, script_fields,
};
use crate::bot::expiry::Expiry;
use crate::bot::memory::{MemoryWrite, plan_memory, plan_remember};
use crate::bot::run::RunQueue;
use crate::bot::run::action::{self, HistoryScope, answer as answer_history};
use crate::bot::run::auto_review::ApprovalGate;
use crate::bot::run::prompt::HistoryCursor;
use crate::commands::CommandPlane;
use crate::config::LimitsConfig;
use crate::conversation::drafts::MessageDraft;
use crate::state::SharedRuntime;
use crate::state::{RuleView, RunView, State, VaultRequestView};

/// The refusal one Run reads when its Board Task claim no longer owns it.
const NO_TASK_CLAIM: &str =
    "This Run no longer owns its Board Task, so it cannot start a Subagent.";
/// The refusal one Run reads when it acts on a Subagent lane that belongs to
/// another claim of its Thread.
const NOT_YOUR_LANE: &str = "This Subagent does not belong to the Run's Board Task claim.";
use crate::store::read::{BotReplyQuery, HistorySnapshot, PendingDeliveryQuery};
use crate::store::{
    AppendRequest, ContinuationWrite, ReasoningRow, ReasoningWrite, RunMetadataWrite,
    VaultValueWrite,
};
use neha::diagnostics::scrub_error;

mod approval;
mod compaction;
mod mcp;
use approval::ApprovalPlan;
#[cfg(test)]
pub(crate) use compaction::snapshot_bot_replied_since;
pub(crate) use compaction::{
    Compactor, FlushedNote, KEPT_TEXT_PERCENT, mid_run_cut, summary_message, summary_up_to_at,
};
pub(crate) use mcp::{ExposedMcpTool, McpCatalog, mcp_call_identity_matches};

/// The longest name a Model's tool may take.
pub(crate) const MAX_TOOL_NAME_BYTES: usize = 64;

/// Builds the one terminal event every finished Run records.
///
/// Every producer of [`EventKind::RunFinished`] goes through this function so
/// the wire shape, the acting User, and the Bot author stay in one place.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finish_run(
    bot: Id,
    acting: Id,
    run: Id,
    status: crate::state::RunStatus,
    reply: Option<Id>,
    usage: neha::usage::Usage,
    error: Option<String>,
    tainted: Option<bool>,
    subagents_pending: bool,
) -> EventDraft {
    let data = RunFinished {
        run,
        status,
        reply,
        usage: Some(usage),
        error,
        tainted,
        subagents_pending,
    };
    EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        serde_json::to_value(data).expect("RunFinished serializes"),
    )
    .acting(acting)
}

/// The pieces of one run's prompt that a silent note turn can change.
#[derive(Clone)]
pub(crate) struct PromptParts {
    pub(crate) bot_name: String,
    pub(crate) bot: Id,
    pub(crate) chat: Id,
    pub(crate) run: Id,
    pub(crate) acting: Id,
    pub(crate) skills: String,
    /// Enabled servers this Run's discovery could not read.
    pub(crate) unavailable_mcps: Vec<crate::bot::run::UnavailableMcp>,
    /// Preloaded thread preview texts for completed prerequisite Board Tasks.
    pub(crate) prerequisite_previews: HashMap<Id, String>,
    /// Process-local prompt consumption and credential state.
    pub(crate) runtime: SharedRuntime,
}

/// The guidance a successful Handoff returns so the Model ends its turn.
const HANDOFF_NOTE: &str =
    "Handoff recorded and target Bot queued. End your turn now without sending another message.";

/// Returns the Bot members a Run in `chat` may hand work to.
///
/// A member whose Bot the state does not hold cannot be named, so it is
/// absent: every refusal then lists only Bots the Group can resolve.
fn group_bot_members(state: &State, chat: Id) -> Result<Vec<(Id, String)>, LoopError> {
    // Handoff targets belong to this Thread's container, including a Board.
    let (members, _) = state
        .threaded_members(chat)
        .ok_or_else(|| LoopError::Record("this Run is not in a Group".to_owned()))?;
    Ok(members
        .iter()
        .filter_map(|member| match member.member {
            neha::record::GroupMemberRef::Bot { id } => {
                state.bots.get(&id).map(|bot| (id, bot.name.clone()))
            }
            _ => None,
        })
        .collect())
}

/// Resolves a Handoff target by Bot id or exact Group Bot name.
///
/// A Bot id wins over a name that happens to look like one. A name match
/// ignores case and one optional leading `@`. Unknown or ambiguous targets
/// are refused with the Group's Bot names and ids, so the Model can correct
/// the call on its next step. The source Bot is not offered as a target: a
/// Handoff to itself is refused by the Handoff write.
fn resolve_handoff_target(members: &[(Id, String)], source: Id, to: &str) -> Result<Id, String> {
    let wanted = to.trim();
    if let Ok(id) = wanted.parse::<Id>() {
        return if members.iter().any(|(member, _)| *member == id) {
            Ok(id)
        } else {
            Err(unknown_handoff_target(wanted, members, source))
        };
    }
    let wanted = wanted.strip_prefix('@').unwrap_or(wanted).trim();
    // The source Bot is never a target, so a Bot that shares its name must not
    // read as an ambiguity, and the source never appears in the candidates.
    let matches: Vec<&(Id, String)> = members
        .iter()
        .filter(|(id, _)| *id != source)
        .filter(|(_, name)| name.trim().to_lowercase() == wanted.to_lowercase())
        .collect();
    match matches.as_slice() {
        [] => Err(unknown_handoff_target(wanted, members, source)),
        [(id, _)] => Ok(*id),
        _ => {
            let candidates = matches
                .iter()
                .map(|(id, name)| format!("{name} ({id})"))
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "Ambiguous Group Bot \"{wanted}\". Bots with that name in this Group: {candidates}."
            ))
        }
    }
}

/// The refusal for a target no Group Bot matches.
fn unknown_handoff_target(name: &str, members: &[(Id, String)], source: Id) -> String {
    let candidates = members
        .iter()
        .filter(|(id, _)| *id != source)
        .map(|(id, name)| format!("{name} ({id})"))
        .collect::<Vec<_>>()
        .join(", ");
    if candidates.is_empty() {
        format!("Unknown Group Bot \"{name}\". This Group has no other Bot member.")
    } else {
        format!("Unknown Group Bot \"{name}\". Available Bots in this Group: {candidates}.")
    }
}

/// Why the Computer a Run works on stopped admitting new work.
///
/// Hosted Compute can revoke a Computer's eligibility while a Run is in
/// flight: the Deployment was paused, the credit ran out, or the owner reached
/// their monthly limit. The Worker behind that Computer is going away, so the
/// Run must stop at its next safe point instead of spending the drain grace on
/// a Model step or an Action its Computer can no longer finish.
pub(crate) fn draining_refusal(
    worker: Option<&crate::workers::WorkerRuntime>,
    state: crate::state::StateRef<'_>,
    run: Id,
) -> Option<String> {
    let computer = {
        let state = state.read().ok()?;
        let run = state.runs.get(&run)?;
        run.computer
            .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer))?
    };
    worker?.draining_reason(computer)
}

/// Decides one direct SSH action again against the settings a dispatch bound.
///
/// A call an Allow rule ran without a card has no answer to compare its
/// settings with. The approval policy has one authoritative implementation, so
/// dispatch asks it again with the snapshot of the runtime that will run the
/// action; `Ok(false)` means the decision that allowed the call no longer
/// allows it on the machine the runtime would reach.
pub(crate) fn bound_ssh_decision_holds(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: (&neha::record::SshComputerConfig, &str),
) -> Result<bool, LoopError> {
    Ok(matches!(
        approval::plan_approval_bound(state, log, call, Some(bound))?,
        ApprovalPlan::Allow(_)
    ))
}

/// Where one run records what it does.
///
/// The log borrows the same command authority the server and the Run's pump
/// hold, so every record, Card, and admission check uses one plane. The pump's
/// narrow handles travel with it for the Model call and the worker wake.
#[derive(Clone)]
pub(crate) struct RunLog<'a> {
    /// The command authority every Run and Bot tool shares.
    pub(crate) plane: &'a CommandPlane,
    /// The queue and its Model handles, so a record operation can wake a lane.
    pub(crate) deps: &'a crate::bot::run::RunDeps,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) run: Id,
    /// The Chat the run works in.
    pub(crate) chat: Id,
    pub(crate) cwd: Option<String>,
    /// The access this run's actions carry, pinned when it started.
    pub(crate) access: crate::state::AccessView,
    /// The events of each Card a tool made, waiting for the action's result.
    ///
    /// A Card's File and Message are recorded in the same append as the
    /// action's result: an append that fails leaves no Card and no orphan.
    pub(crate) cards: std::sync::Arc<Mutex<HashMap<Id, Vec<EventDraft>>>>,
    /// Whether this run already attempted a compaction. A run attempts one
    /// summary at most: a flush that wrote notes is not run again when the
    /// summary that followed it failed.
    pub(crate) attempted: std::sync::Arc<AtomicBool>,
    /// The pieces of the prompt a silent note turn can change.
    pub(crate) parts: PromptParts,
    /// The Chat-history entries the request prompt holds, captured from the
    /// same snapshot that built it. A mid-run compaction summarizes a prefix
    /// of this list, so its boundary is the entry's record cursor rather than
    /// a cursor re-derived from the projection.
    pub(crate) history_cursors: Vec<HistoryCursor>,
}

impl<'a> RunLog<'a> {
    /// The record this run appends through.
    pub(crate) fn store(&self) -> &'a crate::store::ProjectedStore {
        &self.plane.store
    }

    /// The in-process projection.
    pub(crate) fn state(&self) -> crate::state::StateRef<'a> {
        &self.plane.state
    }

    /// The live event stream a record append broadcasts on.
    pub(crate) fn events(&self) -> &'a tokio::sync::broadcast::Sender<Event> {
        &self.plane.events
    }

    /// The event fanout the server shares.
    pub(crate) fn fanout(&self) -> &'a crate::server::FanoutRouter {
        &self.plane.fanout
    }

    /// The queue whose per-Bot gate serializes this run's appends with a stop,
    /// a start, and the run's own end.
    pub(crate) fn runs(&self) -> &'a RunQueue {
        &self.plane.runs
    }

    /// The live Computer channels used by Standing Work admission.
    pub(crate) fn links(&self) -> &'a crate::computer_link::ComputerLinks {
        &self.plane.links
    }

    /// Where a picture an action made is stored for the record to name.
    pub(crate) fn blobs(&self) -> &'a Blobs {
        &self.plane.blobs
    }

    /// The command-plane locks a Run's writes share with commands, in the
    /// global order. A memory write's plan and its append take the approvals
    /// lock: two calls that plan against the same projection must not both
    /// write, or the record holds an event the projection refuses on replay.
    pub(crate) fn locks(&self) -> &'a crate::commands::Locks {
        &self.plane.locks
    }

    /// The clock and limit used when this run asks an unattended request.
    pub(crate) fn expiry(&self) -> &'a Expiry {
        &self.plane.expiry
    }

    /// Standing Work limits and serialized firing decisions.
    pub(crate) fn standing(&self) -> &'a crate::bot::automation::StandingControl {
        &self.plane.standing
    }

    /// Returns whether the owning Space has begun a fatal or normal close.
    pub(crate) fn is_closed(&self) -> bool {
        self.plane.is_closed()
    }

    /// Returns whether the owning Pod began handing this Space to another owner.
    ///
    /// A drain is not a close: the Run stops at its next safe point and keeps
    /// its place in the record instead of failing or being cancelled.
    pub(crate) fn pod_draining(&self) -> bool {
        self.plane.runs.draining()
    }

    /// Returns the budget that stops this Run before its next Provider attempt
    /// or Action dispatch.
    pub(crate) fn budget_exceeded(&self) -> Option<BudgetExceeded> {
        let state = self.state().read().ok()?;
        let run = state.runs.get(&self.run)?;
        exceeded_budget(
            run.origin,
            run.actions.len(),
            run.budget_deadline,
            run.started_at,
            self.standing().limits,
            self.expiry().clock().now(),
        )
    }

    /// Why this Run's Computer stopped admitting a new step or Action.
    pub(crate) fn draining_refusal(&self) -> Option<String> {
        draining_refusal(self.plane.worker_runtime.as_deref(), self.state(), self.run)
    }

    /// Whether the run still holds its Bot: `false` once its end is recorded.
    fn is_active(&self) -> Result<bool, LoopError> {
        let state = self
            .plane
            .state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .runs
            .get(&self.run)
            .is_some_and(|run| run.status.is_active()))
    }

    /// The observation the run's current Model decision was bound to.
    ///
    /// It travels in the reply and in the events that park or start its calls,
    /// so a restart resumes the same screen binding. `None` is a decision the
    /// run had no picture for.
    fn decision(&self) -> Option<u64> {
        self.state()
            .read()
            .ok()
            .and_then(|state| state.run_decision(self.run))
    }

    /// The claim of the Board Task in this Run's Thread, as the record holds
    /// it; `None` when no Task owns the Thread.
    ///
    /// The claim is read before the request is written: a parent that ended
    /// and left Hot state is still part of it, which Hot state alone cannot
    /// tell. A claim the record cannot walk to its start is returned as it
    /// is, for the reader to treat strictly.
    async fn thread_claim(&self) -> Result<Option<crate::state::TaskChain>, LoopError> {
        self.claim_of_thread(self.run).await
    }

    /// The claim of the Board Task in `run`'s Thread, as the record holds it.
    async fn claim_of_thread(&self, run: Id) -> Result<Option<crate::state::TaskChain>, LoopError> {
        let task = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&run) else {
                return Ok(None);
            };
            state
                .task_for_thread(run.chat, state.run_thread(run))
                .cloned()
        };
        match task {
            Some(task) => crate::state::task_chain::resolve(&self.plane.store, self.state(), &task)
                .await
                .map(Some)
                .map_err(|error| LoopError::Record(error.to_string())),
            None => Ok(None),
        }
    }

    /// Returns the deadline this run's next unattended request carries.
    async fn expires_at(&self) -> Result<Option<neha::time::Timestamp>, LoopError> {
        // Only a Subagent or a delivery Run reads the claim: every other
        // origin is decided by its own branch, and resolving a claim costs a
        // record read inside whatever asked for the card.
        let reads_claim = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state.runs.get(&self.run).is_some_and(|run| {
                matches!(
                    run.origin,
                    neha::record::RunOrigin::Subagent | neha::record::RunOrigin::SubagentDelivery
                )
            })
        };
        // The claim is resolved from the record before the read lock is
        // taken, and the lock is not held across the read.
        let chain = if reads_claim {
            self.thread_claim().await?
        } else {
            None
        };
        let state = self
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&self.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;

        Ok(self.expiry().expires_at(&state, run, chain.as_ref()))
    }

    /// Whether the run owes a fresh screenshot after the action being
    /// recorded.
    ///
    /// Dispatch sets the requirement when it refuses a stale screen input, and
    /// the record carries it so a restart refuses every later input the same.
    fn observation_required(&self) -> bool {
        self.state()
            .read()
            .is_ok_and(|state| state.observation_required(self.run))
    }

    /// Appends one run command and streams its events to subscribers.
    ///
    /// The Bot's gate is held across the read of the run's status and the
    /// append, so a stop that lands first is seen here and this event is not
    /// recorded after the run ended. A run whose end is recorded writes
    /// nothing more.
    async fn record(&self, request: AppendRequest) -> Result<(), LoopError> {
        let _gate = self.runs().gate(self.bot).await;
        self.record_locked(request).await
    }

    /// Records one Subagent effect only while its parent may still derive it.
    ///
    /// The Bot's gate is held across the claim read and the append, so a Task
    /// release, stop, or settlement that lands first is seen here: the effect
    /// is refused and nothing is recorded. The drafts already answer the tool
    /// call, so a refusal leaves that answer to be recorded like any other.
    async fn append_subagent(
        &self,
        parent: Id,
        lane: Option<Id>,
        drafts: Vec<EventDraft>,
    ) -> Result<bool, LoopError> {
        let command = Id::new();
        let request = AppendRequest::new(command, format!("run.record:{command}"), drafts);
        let _gate = self.runs().gate(self.bot).await;
        let (run, task) = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&parent).cloned() else {
                return Ok(false);
            };
            let task = state
                .task_for_thread(run.chat, state.run_thread(&run))
                .cloned();
            (run, task)
        };
        let chain = self.claim_of_thread(parent).await?;
        if !crate::state::task_chain::may_derive(&run, task.as_ref(), chain.as_ref()) {
            return Ok(false);
        }
        // The claim was resolved from the record, so a walk that did not reach
        // its start is a missing row rather than a lane this Run may open.
        if task
            .as_ref()
            .is_some_and(|task| crate::state::task_chain::is_bound(task.state))
            && chain.as_ref().is_none_or(|chain| !chain.is_complete())
        {
            return Ok(false);
        }
        // A follow-up names a lane: the lane's latest Run is read again under
        // the gate and checked against the claim the record holds, not the
        // one Hot state still shows.
        if let Some(lane) = lane
            && !self
                .log_owns_lane(&run, lane, task.as_ref(), chain.as_ref())
                .await?
        {
            return Ok(false);
        }
        self.record_locked(request).await?;
        Ok(true)
    }

    /// Whether this Run may stop the Subagent lanes behind `targets`.
    ///
    /// The caller holds the Bot's gate. A Run acts only on the lanes its own
    /// claim owns: while a Board Task is bound, only its claim reaches the
    /// children that claim spawned, and an ordinary Run of the Thread never
    /// does. The claim is read from the record, so a parent that left Hot
    /// state still decides. A Thread no Task holds keeps the ordinary rule.
    async fn may_stop_lanes(&self, targets: &[Id]) -> Result<bool, LoopError> {
        let locked = || LoopError::Record("the Space state is locked".to_owned());
        let (caller, task) = {
            let state = self.state().read().map_err(|_| locked())?;
            let Some(caller) = state.runs.get(&self.run).cloned() else {
                return Ok(false);
            };
            let task = state
                .task_for_thread(caller.chat, state.run_thread(&caller))
                .cloned();
            (caller, task)
        };
        let Some(task) = task else {
            return Ok(true);
        };
        let chain = self.claim_of_thread(self.run).await?;
        if !crate::state::task_chain::may_derive(&caller, Some(&task), chain.as_ref()) {
            return Ok(false);
        }
        // A stop the claim cannot be walked to its start for may reach a lane
        // the Task still owns, so it is refused rather than guessed.
        if chain.as_ref().is_none_or(|chain| !chain.is_complete()) {
            return Ok(false);
        }
        for target in targets {
            let Some(target) = self.run_view(*target).await? else {
                return Ok(false);
            };
            let parent = match target.subagent_parent {
                Some(parent) => self.run_view(parent).await?,
                None => None,
            };
            if !crate::state::task_chain::may_touch_lane(
                &caller,
                &target,
                parent.as_ref(),
                Some(&task),
                chain.as_ref(),
            ) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// One Run's view: from Hot state, or from the projection once it ended.
    async fn run_view(&self, run: Id) -> Result<Option<RunView>, LoopError> {
        if let Some(view) = self
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?
            .runs
            .get(&run)
            .cloned()
        {
            return Ok(Some(view));
        }
        Ok(self
            .plane
            .store
            .reader()
            .runs_by_ids(&[run])
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
            .runs
            .into_iter()
            .next()
            .map(|snapshot| snapshot.run))
    }

    /// Whether `run` may continue the Subagent lane `lane`, by the lane's
    /// latest Run and the claim `chain` the caller resolved under the gate.
    async fn log_owns_lane(
        &self,
        run: &RunView,
        lane: Id,
        task: Option<&crate::state::TaskView>,
        chain: Option<&crate::state::TaskChain>,
    ) -> Result<bool, LoopError> {
        // The lane is scoped the way the tool call is: the caller's Chat,
        // Bot, Acting User, and Thread.
        let thread = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state.run_thread_id(run)
        };
        let latest = self
            .plane
            .store
            .subagent_runs(crate::store::read::SubagentQuery {
                chat: Some(run.chat),
                bot: Some(run.bot),
                acting: Some(run.acting),
                subagent: Some(lane),
                thread: Some(thread),
                limit: Some(1),
                active_only: false,
            })
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
            .runs
            .into_iter()
            .next()
            .map(|meta| meta.id);
        let Some(latest) = latest else {
            return Ok(false);
        };
        let Some(latest) = self.run_view(latest).await? else {
            return Ok(false);
        };
        let parent = match latest.subagent_parent {
            Some(parent) => self.run_view(parent).await?,
            None => None,
        };
        Ok(crate::state::task_chain::may_touch_lane(
            run,
            &latest,
            parent.as_ref(),
            task,
            chain,
        ))
    }

    /// Appends one run command with the Bot's gate already held.
    async fn record_locked(&self, request: AppendRequest) -> Result<(), LoopError> {
        if !self.is_active()? {
            return Err(LoopError::Cancelled);
        }
        self.plane
            .store
            .append(request)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        Ok(())
    }

    /// Appends the events of the run and streams them to subscribers.
    pub(crate) async fn append(&self, drafts: Vec<EventDraft>) -> Result<(), LoopError> {
        self.record_with_vault(drafts, Vec::new()).await
    }

    /// Appends one Action's start under the Bot's gate.
    ///
    /// The drain check runs after the gate is held: a drain that begins while
    /// the append waits for the gate must not record an Action that the Pod
    /// will not run. Returning [`LoopError::Draining`] leaves the Run Running
    /// for its new owner, which replays this call.
    async fn append_action_started(&self, drafts: Vec<EventDraft>) -> Result<(), LoopError> {
        let command = Id::new();
        let request = AppendRequest::new(command, format!("run.record:{command}"), drafts);
        let _gate = self.runs().gate(self.bot).await;
        if self.pod_draining() {
            return Err(LoopError::Draining);
        }
        self.record_locked(request).await
    }

    /// Appends events at one explicit time.
    ///
    /// A Canvas edit states the time its answer names, so the recorded save
    /// and the answer the Model read carry the same instant.
    pub(crate) async fn append_at(
        &self,
        drafts: Vec<EventDraft>,
        at: neha::time::Timestamp,
    ) -> Result<(), LoopError> {
        let command = Id::new();
        self.record(
            AppendRequest::new(command, format!("run.record:{command}"), drafts).with_at(at),
        )
        .await
    }

    /// Records a Handoff from this Run to another Bot in the same Thread.
    ///
    /// The target resolves from the Group's Bot members, so the Model names
    /// either a Bot id or its exact Group Bot name. A target that does not
    /// resolve refuses the call as a tool result and records no Message.
    ///
    /// Returns the resolved target with the tool result the Model reads.
    pub(crate) async fn handoff_to_bot(
        &self,
        groups: &crate::commands::GroupLocks,
        to: &str,
        text: String,
    ) -> Result<(Id, Value), LoopError> {
        let target = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let members = group_bot_members(&state, self.chat)?;
            resolve_handoff_target(&members, self.bot, to).map_err(LoopError::Record)?
        };
        // A Handoff writes a Message, so it admits like every other write.
        // The dispatched action already checked the acting Member.
        let context = self.plane.context(Id::new());
        crate::commands::admit_write_gate(&context, self.acting, true, false)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let runtime = self.plane.runtime.clone();
        let token = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let mut runtime = runtime
                .lock()
                .map_err(|_| LoopError::Record("the runtime state is locked".to_owned()))?;
            let token = crate::state::BotToken {
                bot: self.bot,
                chat: self.chat,
                run: self.run,
                acting: self.acting,
                subagent: None,
                expires: Instant::now() + Duration::from_secs(60),
            };
            runtime
                .issue_run_token(&state, token.clone())
                .ok_or_else(|| LoopError::Record("the run is no longer active".to_owned()))?;
            token
        };
        crate::commands::bot_handoff_message(
            crate::commands::HandoffDeps {
                store: self.store(),
                state: self.state(),
                runtime: &runtime,
                groups,
                runs: self.runs(),
            },
            crate::commands::HandoffRequest {
                token: &token,
                chat: self.chat,
                to: target,
                text,
                file: None,
            },
            Id::new(),
            self.standing().limits.max_thread_handoffs,
        )
        .await
        .map(|outcome| {
            let mut result = outcome.result;
            result["note"] = json!(HANDOFF_NOTE);
            (target, result)
        })
        .map_err(|error| LoopError::Record(error.to_string()))
    }

    /// Appends events and Vault value changes in the same transaction.
    async fn record_with_vault(
        &self,
        drafts: Vec<EventDraft>,
        vault_writes: Vec<VaultValueWrite>,
    ) -> Result<(), LoopError> {
        let command = Id::new();
        self.record(
            AppendRequest::new(command, format!("run.record:{command}"), drafts)
                .with_vault_writes(vault_writes),
        )
        .await
    }

    /// Appends the reply, reasoning, metadata, and provider-native state in one transaction.
    async fn append_reply(
        &self,
        drafts: Vec<EventDraft>,
        step: u32,
        continuation: Option<neha_loop::Continuation>,
        reasoning: Option<ReasoningRow>,
        model_name: &str,
        thinking_level: Option<ThinkingLevel>,
    ) -> Result<(), LoopError> {
        let command = Id::new();
        self.record(
            AppendRequest::new(command, format!("run.record:{command}"), drafts)
                .with_continuation(ContinuationWrite {
                    run: self.run,
                    step,
                    continuation,
                })
                .with_reasoning(ReasoningWrite {
                    run: self.run,
                    step,
                    row: reasoning,
                })
                .with_run_metadata(RunMetadataWrite {
                    run: self.run,
                    model_name: model_name.to_owned(),
                    thinking_level,
                }),
        )
        .await
    }

    /// Returns an event the Bot writes for the User it acts for.
    pub(crate) fn bot_draft(&self, kind: EventKind, data: Value) -> EventDraft {
        EventDraft::new(kind, Author::Bot(self.bot), data).acting(self.acting)
    }

    /// Keeps the events of a Card until the action that made it finishes.
    pub(crate) fn stage_card(&self, action: Id, drafts: Vec<EventDraft>) {
        if let Ok(mut cards) = self.cards.lock() {
            cards.insert(action, drafts);
        }
    }

    /// Takes the events of the Card one action made.
    fn take_card(&self, action: Id) -> Vec<EventDraft> {
        self.cards
            .lock()
            .ok()
            .and_then(|mut cards| cards.remove(&action))
            .unwrap_or_default()
    }

    /// Writes the notes a compaction's silent turn found.
    ///
    /// A note is the Bot's own record entry, written for the User it acts for:
    /// it posts nothing in the Conversation and asks no approval. A capacity
    /// refusal changes no entry, and a turn that failed to write one note
    /// skips the rest instead of blocking the compaction.
    pub(crate) async fn write_notes(
        &self,
        compactor: &Compactor<'_>,
        conversation: &[LoopMessage],
        tools: &[neha_loop::model::ToolSpec],
        mcp_catalog: &str,
    ) {
        let messages = self.flushed_conversation(conversation, mcp_catalog);
        self.write_flushed_notes(compactor.flush(&messages, tools).await)
            .await;
    }

    /// Writes the notes one silent turn found, in the scope the conversation
    /// decides, and merges the notes each one replaces.
    pub(crate) async fn write_flushed_notes(&self, notes: Vec<FlushedNote>) {
        let context = self.plane.context(Id::new());
        if crate::commands::admit_write_gate(&context, self.acting, true, true)
            .await
            .is_err()
        {
            // A frozen Space or an inactive member must not get silent
            // compaction notes; the compaction itself may still finish.
            return;
        }
        for note in notes {
            let _write = self.locks().approvals().await;
            let write = {
                let Ok(state) = self.state().read() else {
                    return;
                };
                let Some(owner) = state.bots.get(&self.bot).map(|bot| bot.owner) else {
                    return;
                };
                plan_remember(
                    &state,
                    self.bot,
                    owner,
                    self.acting,
                    self.chat,
                    self.run,
                    MemoryKind::Note,
                    None,
                    &note.text,
                    &note.replaces,
                )
            };
            let MemoryWrite::Add { entry, .. } = write else {
                continue;
            };
            let Ok(data) = serde_json::to_value(&entry) else {
                return;
            };
            if let Err(error) = self
                .append(vec![self.bot_draft(EventKind::MemoryAdded, data)])
                .await
            {
                tracing::warn!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "record_compaction_note",
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "cannot record a compaction note"
                );
                return;
            }
        }
    }

    /// Returns the conversation a silent note turn reads.
    ///
    /// The turn reads the memory section, so it can name the notes it
    /// replaces. A start-of-run compaction passes the Chat history alone; a
    /// mid-run one already carries the system prompt. The prompt is rebuilt
    /// from the record alone: the one-time resume note rides one request's
    /// projection and never enters a prompt.
    pub(crate) fn flushed_conversation(
        &self,
        conversation: &[LoopMessage],
        mcp_catalog: &str,
    ) -> Vec<LoopMessage> {
        let mut messages = conversation.to_vec();
        if !messages
            .first()
            .is_some_and(|message| message.role == LoopRole::System)
        {
            messages.insert(
                0,
                LoopMessage::system(super::prompt::prompt_for_with_previews(
                    self.state(),
                    &self.parts.bot_name,
                    self.parts.bot,
                    self.parts.chat,
                    self.parts.run,
                    self.parts.acting,
                    &self.parts.skills,
                    mcp_catalog,
                    &self.parts.unavailable_mcps,
                )),
            );
        }
        messages
    }

    /// Records the summary that replaces a span of the Chat's Messages.
    pub(crate) async fn record_compaction(
        &self,
        thread: Option<Id>,
        up_to_seq: Seq,
        summary: String,
    ) -> Result<(), LoopError> {
        let data = serde_json::to_value(Compacted {
            chat: self.chat,
            thread,
            bot: self.bot,
            up_to_seq,
            summary,
        })
        .map_err(|error| LoopError::Record(error.to_string()))?;
        self.append(vec![self.bot_draft(EventKind::ChatCompacted, data)])
            .await
    }
}

/// A test seam: a test pauses one Bot's next memory write between planning it
/// and appending it, so a command can be interleaved deterministically.
#[cfg(feature = "test-support")]
pub(crate) mod memory_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    pub(crate) type MemoryPause = (Arc<Notify>, Arc<Notify>);

    static MEMORY_PAUSES: Mutex<Option<HashMap<Id, MemoryPause>>> = Mutex::new(None);

    /// Installs a pause for one Bot's next memory write; returns (reached,
    /// release). The write holds the Space's write lock while it waits.
    pub(crate) fn pause_for_test(bot: Id) -> MemoryPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        MEMORY_PAUSES
            .lock()
            .expect("memory pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());

        pause
    }

    static MEMORY_AFTER_PAUSES: Mutex<Option<HashMap<Id, MemoryPause>>> = Mutex::new(None);

    /// Installs a pause after one Bot's next memory write commits; returns
    /// (reached, release).
    pub(crate) fn pause_after_for_test(bot: Id) -> MemoryPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        MEMORY_AFTER_PAUSES
            .lock()
            .expect("memory pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());

        pause
    }

    /// Waits for the test to release a write that already committed.
    pub(crate) async fn after_append(bot: Id) {
        let pause = MEMORY_AFTER_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }

    /// Waits for the test to release the paused write.
    pub(crate) async fn before_append(bot: Id) {
        let pause = MEMORY_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

/// A test seam: a test pauses one Bot's next Subagent tool call, after its
/// Model reply is recorded and before the call runs or records its answer.
#[cfg(feature = "test-support")]
pub(crate) mod subagent_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    /// The (reached, release) pair one test waits on and opens.
    pub(crate) type SubagentPause = (Arc<Notify>, Arc<Notify>);

    static SUBAGENT_PAUSES: Mutex<Option<HashMap<Id, SubagentPause>>> = Mutex::new(None);

    /// Installs a pause for one Bot's next Subagent tool call; returns
    /// (reached, release).
    pub(crate) fn pause_for_test(bot: Id) -> SubagentPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        SUBAGENT_PAUSES
            .lock()
            .expect("subagent pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());

        pause
    }

    /// Waits before a Subagent tool call runs, when a test installed a pause.
    pub(crate) async fn before_call(bot: Id) {
        let pause = SUBAGENT_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

/// The MCP Servers a Run already reached through a successful call.
///
/// Loaded lazily, on the first read or write that needs it: the Run may not be
/// projected yet when it starts. Only a successful call proves a Server worth
/// trusting — a failure or timeout must not silence the next Auto review.
#[derive(Default)]
pub(crate) struct TrustedMcp {
    loaded: bool,
    servers: std::collections::HashSet<Id>,
}

impl TrustedMcp {
    /// Whether the Run's recorded Actions were already folded in.
    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Folds in the Run's recorded Actions, once.
    pub(crate) fn load(&mut self, servers: std::collections::HashSet<Id>) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.servers.extend(servers);
    }

    /// Whether this Server answered the Run successfully before.
    pub(crate) fn is_trusted(&self, server: Id) -> bool {
        self.servers.contains(&server)
    }

    /// Records what one finished call proved about its Server.
    ///
    /// Only a successful answer trusts a Server: a failure or timeout must not
    /// silence the next Auto review. Returns whether it trusted one, which is
    /// also the only moment the recorded set is loaded.
    pub(crate) fn observe(&mut self, server: Option<Id>, status: RecordedActionStatus) -> bool {
        if let Some(server) = server
            && matches!(status, RecordedActionStatus::Succeeded)
        {
            self.servers.insert(server);
            return true;
        }
        false
    }
}

/// The system Message a Run sends, frozen for the Provider's cache.
///
/// Built once at Run start and kept byte-identical across steps; only a
/// compaction, which cut away the history the instruction described, replaces
/// it and asks the next request to carry the new bytes.
#[derive(Default)]
pub(crate) struct InstructionState {
    frozen: Option<String>,
    refresh: bool,
}

impl InstructionState {
    fn is_set(&self) -> bool {
        self.frozen.is_some()
    }

    fn set(&mut self, instruction: String) -> String {
        self.frozen = Some(instruction.clone());
        instruction
    }

    fn current(&self) -> String {
        self.frozen.clone().unwrap_or_default()
    }

    fn replace(&mut self, instruction: String) -> String {
        self.frozen = Some(instruction.clone());
        self.refresh = true;
        instruction
    }

    fn take_refreshed(&mut self) -> Option<String> {
        if !self.refresh {
            return None;
        }
        self.refresh = false;
        self.frozen.clone()
    }
}

/// The calls of each step, so an answer or an approval can name a call's
/// position in its step.
#[derive(Default)]
pub(crate) struct CallIndex {
    by_step: std::collections::HashMap<u32, Vec<LoopCall>>,
}

impl CallIndex {
    pub(crate) fn remember(&mut self, step: u32, calls: &[LoopCall]) {
        self.by_step.insert(step, calls.to_vec());
    }

    /// Returns the call's position among the calls of its step.
    ///
    /// The loop keeps each step's call identifiers distinct, so the position is
    /// exact; the record uses it to resume at the same call.
    fn position(&self, step: u32, call: &LoopCall) -> Result<u32, LoopError> {
        let calls = self
            .by_step
            .get(&step)
            .ok_or_else(|| LoopError::Record("the step's calls are not recorded".to_owned()))?;
        calls
            .iter()
            .position(|known| known.call == call.call)
            .and_then(|index| u32::try_from(index).ok())
            .ok_or_else(|| LoopError::Record("the approved call is not in its step".to_owned()))
    }
}

/// Records the steps and actions of one run.
pub(crate) struct RunRecorder<'a> {
    pub(crate) log: RunLog<'a>,
    /// The resolved Model name captured with every reply.
    pub(crate) model_name: String,
    /// The thinking level captured with every reply.
    pub(crate) thinking_level: Option<ThinkingLevel>,
    /// The Vault-aware scrubber used before reasoning reaches the Store.
    pub(crate) reasoning_redactor: Option<&'a dyn ReasoningRedactor>,
    /// The calls of each step the loop asked about.
    pub(crate) call_index: CallIndex,
    /// The MCP tools this run offers, by the name the Model sees.
    pub(crate) mcp: McpCatalog,
    /// What each started action records, by its identifier.
    pub(crate) identities: HashMap<Id, (String, Option<Id>)>,
    /// The sentence a started takeover request will record.
    pub(crate) pending_takeover: Option<String>,
    /// Whether the run's takeover wait was recorded with its request.
    pub(crate) recorded_takeover_wait: bool,
    /// The Model calls a compaction makes, on the run's own Provider.
    pub(crate) compactor: Compactor<'a>,
    /// The MCP Servers this Run already reached through a successful call.
    pub(crate) trusted_mcp: TrustedMcp,
    /// The meter for this Run's Model calls, when billing is available. Auto
    /// review prices its own Model through it.
    pub(crate) meter: Option<std::sync::Arc<crate::billing::RunUsageMeter>>,
    /// Whether the Run already read text it did not write.
    ///
    /// A Run is tainted by external untrusted text only: an MCP server's tool
    /// answer, shell output, a file read, a skill's script, a screen or app
    /// snapshot, or a tainted Subagent delivery or detail read. Space-internal
    /// Messages, Group history, and Canvas are a trusted circle and never set
    /// it. A resumed Run rebuilds this flag from its recorded Actions,
    /// deliveries, and detail reads, so a restart cannot launder a tainted
    /// Run. Silent compaction Note flush is skipped once this is true, so
    /// untrusted text cannot persist into L0 memory without review.
    pub(crate) tainted: bool,
    /// The system Message this Run sends, and whether a compaction asked the
    /// next request to carry a rebuilt one.
    pub(crate) instruction: InstructionState,
}

/// The object-safe asynchronous scrubber one Run applies to Provider reasoning.
pub(crate) trait ReasoningRedactor: Send + Sync {
    /// Returns the bounded storage row with every applicable secret removed.
    fn row(
        &self,
        capture: ReasoningCapture,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ReasoningRow, LoopError>> + Send + '_>,
    >;

    /// Returns `texts` with every Vault value the Run may reach removed.
    ///
    /// `None` means the Space cannot name every value the Run's Computer holds,
    /// so the caller must not send the texts anywhere and asks the User instead.
    fn review_texts<'a>(
        &'a self,
        texts: Vec<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>;
}

/// Adds the calls a step skipped before its card, and the handoff tag, to the
/// card's data when they say something a resume must read.
fn add_approval_skips(
    data: &mut serde_json::Value,
    skipped: &[neha::record::SkippedCall],
    handoff: bool,
) {
    if !skipped.is_empty() {
        data["skipped"] = json!(skipped);
    }
    if handoff {
        data["handoff"] = json!(true);
    }
}

/// Decides one call of a tool an MCP server gives the Bot.
///
/// A read-only tool runs without a card unless an explicit Ask rule names it.
/// A write tool runs when a lasting Allow rule covers it, asks under such an
/// Ask rule, and otherwise asks its first-call card. An Allow rule another Bot
/// of the same acting User holds covers the same server and tool, so a trust
/// answer is never repeated Bot by Bot. The card names the server as the
/// action's target, because no Computer runs it.
async fn approve_mcp(
    recorder: &mut RunRecorder<'_>,
    step: u32,
    call: &LoopCall,
    _action: Id,
    tool: &ExposedMcpTool,
    skipped: &[neha::record::SkippedCall],
    handoff: bool,
) -> Result<neha_loop::Authorization, LoopError> {
    let identity = neha_loop::McpIdentity {
        server: tool.server,
        tool: tool.tool.clone(),
    };
    let dispatched = neha_loop::Dispatched {
        script: None,
        mcp: Some(identity),
        computer: None,
    };
    let (bot, chat, server_name, matching, cross_allow, read_only, approval_mode, may_skip) = {
        let state = recorder
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&recorder.log.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
        let server = state
            .mcp(tool.server)
            .ok_or_else(|| LoopError::Record("the MCP server is no longer connected".to_owned()))?;
        let enabled = state
            .mcps_of(run.bot, recorder.log.acting)
            .iter()
            .any(|enabled| enabled.server == tool.server);
        // A User's lasting answer only travels between Bots of theirs. A Bot
        // someone else owns is not theirs to trust with this answer.
        let cross_bot_allowed = state.owned_bot(run.bot, recorder.log.acting).is_some();
        if !enabled {
            return Ok(neha_loop::Authorization::Refuse(
                "the MCP server is no longer enabled for this Bot".to_owned(),
            ));
        }
        if state.was_denied_in_run(
            recorder.log.run,
            &tool.tool,
            Some(tool.server),
            &call.arguments,
        ) {
            return Ok(neha_loop::Authorization::Refuse(
                "You already tried this action and the user denied it. Do not retry it.".to_owned(),
            ));
        }
        // A rule about a server's tool names the server and the tool; a rule
        // that names no server asks for every server's tool of that name.
        let matching: Vec<RuleView> = state
            .rules_of(run.bot)
            .into_iter()
            .filter(|rule| rule.user == recorder.log.acting && rule.tool == tool.tool)
            .filter(|rule| rule.server.is_none() || rule.server == Some(tool.server))
            .filter(|rule| {
                rule.command_prefix.is_none()
                    && rule.path_prefix.is_none()
                    && rule.skill.is_none()
                    && rule.script.is_none()
            })
            .cloned()
            .collect();
        // A User's lasting Allow rule about one server's tool covers every Bot
        // of theirs, because the Bot is already enabled for that server by its
        // owner. An Ask rule stays with the Bot it was written for.
        let cross_allow: Vec<RuleView> = state
            .rules
            .iter()
            .filter(|_| cross_bot_allowed)
            .filter(|rule| rule.bot != run.bot && rule.effect == RuleEffect::Allow)
            .filter(|rule| rule.user == recorder.log.acting)
            .filter(|rule| rule.server == Some(tool.server) && rule.tool == tool.tool)
            .filter(|rule| {
                rule.command_prefix.is_none()
                    && rule.path_prefix.is_none()
                    && rule.skill.is_none()
                    && rule.script.is_none()
            })
            .filter(|rule| state.owned_bot(rule.bot, recorder.log.acting).is_some())
            .cloned()
            .collect();
        let read_only =
            mcp_tool_is_read_only(&tool.tool, tool.read_only_hint, tool.destructive_hint);
        let approval_mode = state.approval_mode(recorder.log.acting);
        let may_skip = approval::minimal_prompts_may_skip(&state, run);
        (
            run.bot,
            run.chat,
            server.name.clone(),
            matching,
            cross_allow,
            read_only,
            approval_mode,
            may_skip,
        )
    };
    let never_ask = approval_mode == neha::record::ApprovalMode::NeverAsk;
    let ask_rule = matching
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .max_by_key(|rule| rule_specificity(rule))
        .map(|rule| rule.rule);
    // A lasting Allow a User answered covers the call; a first-time call does
    // not. A tainted Run reviews a call no lasting answer covers, even when a
    // read-only tool would otherwise run.
    let trusted = match decisive_rule(&matching) {
        Some(Decision::Allow) => true,
        Some(Decision::Wait) => false,
        None => !cross_allow.is_empty(),
    };
    recorder.ensure_trusted_mcp_servers();
    let server_trusted = read_only && recorder.trusted_mcp.is_trusted(tool.server);
    // Minimal prompts skips a routine call only in an attended private Chat
    // where a person is watching. A Group or unattended Run keeps its first
    // call card. A tainted Run keeps every first write that no lasting answer
    // covers, whatever the mode: injected text must not reach a new Server
    // silently.
    let mode_skips = never_ask && ask_rule.is_none() && may_skip;
    let tainted_write = recorder.tainted && !read_only && !trusted && ask_rule.is_none();
    // Only the place Minimal prompts already skips routine calls hands a
    // tainted first write to a reviewer. A Group or unattended Run must keep
    // its human card: a configured review Model must never turn the mandatory
    // first-call confirmation into an automatic allow.
    let tainted_review = mode_skips && tainted_write;
    let mut allowed = if mode_skips && !tainted_write {
        true
    } else if read_only {
        // A read-only call asks nothing unless the User tightened its tool.
        // The trusted-Server shortcut only skips a repeated Auto review; it
        // never overrides the User's explicit Ask.
        ask_rule.is_none()
    } else {
        // A Bot's own rules decide first: its explicit Ask is never overridden
        // by another Bot's Allow, even when that Allow is more specific. Only a
        // Bot with no rule at all falls back to its User's other Bots.
        trusted
    };
    let mut review_reason = None;
    let mut review_card = false;
    let would_ask = !allowed;
    let tainted_untrusted = recorder.tainted && !trusted;
    // An Ask rule the User wrote stays their decision: neither a routine
    // review nor a tainted Run's review may answer it.
    let review_due = (approval_mode == neha::record::ApprovalMode::Auto || tainted_review)
        && ask_rule.is_none()
        && !server_trusted
        && (would_ask || tainted_untrusted);
    if review_due {
        // Auto keeps the Standard rules until a review says one routine write
        // serves the request; without a usable review Model it is Standard.
        // Minimal prompts hands only a tainted first write to a configured
        // reviewer: every other skip stays a skip.
        let deps = recorder.log.deps;
        let target = if approval_mode == neha::record::ApprovalMode::Auto {
            match crate::bot::run::auto_review::effective_gate(Some(deps), recorder.log.acting)
                .await
            {
                ApprovalGate::Auto(target) => Some(target),
                _ => None,
            }
        } else {
            crate::bot::run::auto_review::review_target(Some(deps))
                .await
                .map(Box::new)
        };
        if let Some(target) = target {
            let decision = crate::bot::run::auto_review::review_call(
                deps,
                &recorder.log,
                recorder.reasoning_redactor,
                &target,
                recorder.meter.as_deref(),
                &tool.tool,
                Some(&server_name),
                &call.arguments,
            )
            .await?;
            if decision.allows() {
                // The review ran off the state read before the call. A User
                // who added an Ask rule or changed the mode meanwhile wins
                // over the stale answer, so recheck both before allowing.
                let stale = recorder.log.state().read().map_or(true, |state| {
                    state.approval_mode(recorder.log.acting) != approval_mode
                        || state.rules_of(bot).iter().any(|rule| {
                            rule.user == recorder.log.acting
                                && rule.tool == tool.tool
                                && (rule.server.is_none() || rule.server == Some(tool.server))
                                && rule.effect == RuleEffect::Ask
                        })
                });
                allowed = !stale;
                if stale {
                    review_card = !would_ask;
                    review_reason = decision.reason().map(str::to_owned);
                }
            } else if would_ask {
                // The card still asks; the reviewer's sentence says why. A
                // Minimal prompts tainted write asks because of the taint, so
                // the card names review rather than a first call.
                review_reason = decision.reason().map(str::to_owned);
                if tainted_review {
                    review_card = true;
                }
            } else {
                // A tainted Run's call that Standard would run needs the
                // User's answer: the card names Auto review as why.
                allowed = false;
                review_card = true;
                review_reason = decision.reason().map(str::to_owned);
            }
        } else if tainted_review {
            // No usable reviewer: the User answers the tainted write, and the
            // card names the taint rather than a first call as why.
            review_card = true;
        }
    }
    if allowed {
        // The Server joins the trusted set only once a call to it succeeds:
        // a failed or timed-out call proves nothing about it.
        return Ok(neha_loop::Authorization::Allow(dispatched));
    }
    let (reason, rule) = match ask_rule {
        Some(rule) => (neha::record::ApprovalReason::Rule, Some(rule)),
        None if review_card => (neha::record::ApprovalReason::Review, None),
        None => (neha::record::ApprovalReason::FirstMcpCall, None),
    };
    let index = recorder.call_index(step, call)?;
    let approval = Id::new();
    let mut data = json!({
        "approval": approval,
        "run": recorder.log.run,
        "bot": bot,
        "computer": tool.server,
        "chat": chat,
        "acting": recorder.log.acting,
        "action": _action,
        "index": index,
        "step": step,
        "call": call.call,
        "tool": tool.tool,
        "arguments": call.arguments,
        "summary": format!("{server_name}: {}", tool.tool),
        "reason": reason,
        "ambiguous": false,
        "server": tool.server,
        "skill": null,
        "script": null,
        "script_sha256": null,
        "rule": rule,
        "lasting_scope": (!review_card).then(|| json!({ "server": { "server": server_name } })),
        "lasting_scope_display": (!review_card)
            .then(|| json!({ "server": { "server": server_name } })),
        "grant_folder": null,
        "cwd": null,
        "path_style": neha::folder::PathStyle::Posix,
        // A server names its own tools, so a tool called `shell` is the
        // server's tool, not the built-in one: the Space cannot judge what it
        // changes, and the card names no caution.
        "cautions": Vec::<Caution>::new(),
        "decision": recorder.log.decision(),
        "expires_at": recorder.log.expires_at().await?,
    });
    if let Some(reason) = review_reason {
        data["review_reason"] = json!(reason);
    }
    add_approval_skips(&mut data, skipped, handoff);
    let drafts = vec![recorder.log.bot_draft(EventKind::ApprovalRequested, data)];
    recorder.log.append(drafts).await?;

    Ok(neha_loop::Authorization::Wait(neha_loop::Dispatched {
        script: None,
        mcp: Some(neha_loop::McpIdentity {
            server: tool.server,
            tool: tool.tool.clone(),
        }),
        computer: None,
    }))
}

/// Returns the budget that stops this Run at its next safe step boundary.
pub(crate) fn exceeded_budget(
    origin: neha::record::RunOrigin,
    actions: usize,
    deadline: Option<neha::time::Timestamp>,
    started_at: Option<neha::time::Timestamp>,
    limits: LimitsConfig,
    now: neha::time::Timestamp,
) -> Option<BudgetExceeded> {
    let (action_limit, wall_clock) = match origin {
        neha::record::RunOrigin::StandingWork => (
            limits.run_max_actions.min(limits.standing_work_max_actions),
            limits.run_wall_clock.min(limits.standing_work_wall_clock),
        ),
        neha::record::RunOrigin::Subagent => (
            limits.run_max_actions.min(limits.subagent_max_actions),
            limits.run_wall_clock.min(limits.subagent_wall_clock),
        ),
        neha::record::RunOrigin::User
        | neha::record::RunOrigin::BoardTask
        | neha::record::RunOrigin::SubagentDelivery
        | neha::record::RunOrigin::ProcessEvent => (limits.run_max_actions, limits.run_wall_clock),
    };
    if actions >= action_limit as usize {
        return Some(BudgetExceeded::Actions {
            used: actions,
            limit: action_limit,
        });
    }
    let limit_micros = i64::try_from(wall_clock.as_micros()).ok()?;
    // Records written before ordinary Runs carried a deadline still have the
    // RunStarted event time. Derive the same deadline at the check so restored
    // old Runs cannot skip the wall-clock budget.
    let deadline = deadline.or_else(|| {
        let started = started_at?;
        neha::time::Timestamp::from_microseconds(
            started.as_microseconds().checked_add(limit_micros)?,
        )
    })?;
    if now < deadline {
        return None;
    }
    let started = started_at.map_or_else(
        || deadline.as_microseconds().saturating_sub(limit_micros),
        neha::time::Timestamp::as_microseconds,
    );
    let elapsed = now.as_microseconds().saturating_sub(started);
    let elapsed = u64::try_from(elapsed).map_or(Duration::MAX, Duration::from_micros);

    let effective_limit = started_at
        .and_then(|started| {
            deadline
                .as_microseconds()
                .checked_sub(started.as_microseconds())
        })
        .and_then(|micros| u64::try_from(micros).ok())
        .map_or(wall_clock, Duration::from_micros);

    Some(BudgetExceeded::WallClock {
        elapsed,
        limit: effective_limit,
    })
}

impl RunRecorder<'_> {
    /// Rebuilds the instruction from the record as it stands now.
    ///
    /// The MCP catalog is fixed for the Run and sits among the static tool
    /// instructions, so a rebuilt prompt keeps the same prefix ordering as the
    /// one it replaces.
    fn fresh_instruction(&self) -> String {
        let catalog = self.mcp.prompt_catalog();
        super::prompt::prompt_for_with_previews(
            self.log.state(),
            &self.log.parts.bot_name,
            self.log.parts.bot,
            self.log.parts.chat,
            self.log.parts.run,
            self.log.parts.acting,
            &self.log.parts.skills,
            &catalog,
            &self.log.parts.unavailable_mcps,
        )
    }

    /// The system Message this Run sends, built once from the record.
    ///
    /// A later step keeps the same bytes even when the Bot writes a plan or a
    /// memory: those results are in the history the Model already read, and a
    /// frozen prefix is what keeps the Provider's cache warm.
    pub(crate) fn start_instruction(&mut self) -> String {
        if self.instruction.is_set() {
            return self.instruction.current();
        }
        let fresh = self.fresh_instruction();
        self.instruction.set(fresh)
    }

    /// Rebuilds the frozen instruction after a compaction replaced history.
    pub(crate) fn refresh_instruction(&mut self) -> String {
        let refreshed = self.fresh_instruction();
        self.instruction.replace(refreshed)
    }

    /// Rebuilds the Servers this Run already reached, once, before the first
    /// read or write of the set. The set is intentionally not loaded during
    /// Run start: the Run may not be projected yet.
    fn ensure_trusted_mcp_servers(&mut self) {
        if self.trusted_mcp.is_loaded() {
            return;
        }
        let recorded = self
            .log
            .state()
            .read()
            .ok()
            .and_then(|state| {
                state
                    .runs
                    .get(&self.log.run)
                    .map(crate::bot::run::auto_review::trusted_mcp_servers)
            })
            .unwrap_or_default();
        self.trusted_mcp.load(recorded);
    }
}

impl Recorder for RunRecorder<'_> {
    async fn cancelled(&mut self) -> bool {
        self.log.state().read().is_ok_and(|state| {
            !state
                .runs
                .get(&self.log.run)
                .is_some_and(|run| run.status.is_active())
        })
    }

    async fn draining(&mut self) -> bool {
        self.log.pod_draining()
    }

    async fn budget_exceeded(&mut self) -> Option<BudgetExceeded> {
        self.log.budget_exceeded()
    }

    async fn may_end_silently(&mut self) -> bool {
        // A Run that must answer cannot end with no text. The record decides:
        // a Handoff with no newer steer, or an unaddressed silent-eligible Run
        // that took no visible Action, may finish silently.
        self.log
            .state()
            .read()
            .is_ok_and(|state| state.run_may_end_silently(self.log.run))
    }

    async fn instruction(&mut self) -> Result<Option<String>, LoopError> {
        // The instruction was frozen at Run start; only a compaction, which
        // cut away the history it described, replaces it.
        Ok(self.instruction.take_refreshed())
    }

    async fn one_shot_note(&mut self) -> Result<Option<String>, LoopError> {
        let Ok(state) = self.log.state().read() else {
            return Ok(None);
        };

        Ok(self
            .log
            .parts
            .runtime
            .lock()
            .ok()
            .and_then(|mut runtime| runtime.take_resume_note(&state, self.log.run)))
    }

    async fn steers(&mut self) -> Result<Vec<neha_loop::Steer>, LoopError> {
        let (run_chat, steer_ids) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(chat) = state.runs.get(&self.log.run).map(|run| run.chat) else {
                return Ok(Vec::new());
            };
            let ids = state.unconsumed_steers(self.log.run);
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            (chat, ids)
        };
        let projected = self
            .log
            .store()
            .reader()
            .steer_messages(run_chat, steer_ids.clone())
            .await
            .map_err(|error| LoopError::Record(format!("the steers cannot be read: {error}")))?;
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let mut steers = Vec::with_capacity(steer_ids.len());
        for message in steer_ids {
            let text = if let Some(view) = projected.messages.get(&message) {
                let mut text = projected.model_text(view);
                if let Some((seq, entries)) = state.run_steer_contexts.get(&(self.log.run, view.id))
                    && *seq == view.seq
                {
                    text.push_str(&crate::state::app_context_prompt(entries));
                } else if let Some(hot) = state.message(view.id, view.chat)
                    && hot.seq == view.seq
                {
                    text.push_str(&crate::state::app_context_prompt(&hot.app_context));
                }
                text
            } else if let Some(hot) = state.message(message, run_chat) {
                state.model_text(hot)
            } else {
                continue;
            };
            steers.push(neha_loop::Steer { message, text });
        }
        Ok(steers)
    }

    async fn deliveries(&mut self) -> Result<Vec<neha_loop::Delivery>, LoopError> {
        // The Run's own scope is a point read; the finished Subagents are read
        // from the projection so a long-lived Space never scans its Hot Runs.
        let scope = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&self.log.run) else {
                return Ok(Vec::new());
            };
            if run.subagent.is_some() {
                return Ok(Vec::new());
            }
            PendingDeliveryQuery {
                bot: run.bot,
                chat: Some(run.chat),
                acting: Some(run.acting),
                // A main Run reads a stopped child's answer too.
                cancelled: true,
            }
        };
        let candidates = self
            .log
            .store()
            .reader()
            .pending_deliveries(scope)
            .await
            .map_err(|error| {
                LoopError::Record(format!("the deliveries cannot be read: {error}"))
            })?;
        // Which results this Run may read is a Board Task question. The claim
        // is resolved from the record before the read lock is taken, so the
        // walk may read a binding that only the projection holds.
        let task = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            state
                .task_for_thread(run.chat, state.run_thread(run))
                .cloned()
        };
        let chain = match &task {
            Some(task) => Some(
                crate::state::task_chain::resolve(self.log.store(), self.log.state(), task)
                    .await
                    .map_err(|error| LoopError::Record(error.to_string()))?,
            ),
            None => None,
        };
        // Which result a Run may read is one question per child, answered from
        // the claim this caller resolved. The claim reads what its own claim
        // spawned; a result an ordinary Run spawned is read only by a Run
        // outside that claim. A parent the record cannot name may belong to a
        // cancelled claim, so it reads as neither.
        // A delivery Run queued for the claim may read before the queue binds
        // it, so its recorded predecessor counts as membership too.
        let reader_parent = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state
                .runs
                .get(&self.log.run)
                .and_then(|run| run.subagent_parent)
        };
        let reader_is_claim = chain.as_ref().is_some_and(|chain| {
            chain.is_claim(self.log.run)
                || reader_parent.is_some_and(|parent| chain.is_claim(parent))
        });
        let allowed = match (&task, &chain) {
            (Some(_), Some(chain)) => {
                let mut allowed = std::collections::HashSet::new();
                for child in &candidates {
                    let readable = match child.subagent_parent {
                        Some(parent) if chain.is_claim(parent) => reader_is_claim,
                        Some(parent) => {
                            !reader_is_claim
                                && self
                                    .log
                                    .run_view(parent)
                                    .await
                                    .map_err(|error| LoopError::Record(error.to_string()))?
                                    .is_some_and(|parent| {
                                        !crate::state::task_chain::is_claim_run(&parent)
                                    })
                        }
                        None => false,
                    };
                    if readable {
                        allowed.insert(child.id);
                    }
                }
                Some(allowed)
            }
            (None, _) => None,
            // A claim the record cannot walk proves no right to read.
            (Some(_), None) => Some(std::collections::HashSet::new()),
        };
        let (deliveries, tainted): (Vec<neha_loop::Delivery>, bool) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let children = deliveries_in_thread(
                &state,
                self.log.run,
                candidates,
                chain.as_ref(),
                allowed.as_ref(),
            );
            // A Subagent's answer is text this Run did not write. Only a child
            // whose durable flag is `Some(false)` is known clean: a missing
            // flag (a record written before it existed) fails closed.
            let tainted = children.iter().any(|child| child.tainted != Some(false));
            let deliveries = children
                .into_iter()
                .map(|run| neha_loop::Delivery {
                    run: run.id,
                    text: super::prompt::delivery_text(&run),
                })
                .collect();
            (deliveries, tainted)
        };
        // Reading a tainted child's answer taints the Run, so its next durable
        // write is reviewed. The reply keeps the delivered child ids, and each
        // child persists its own flag, which lets a restart rebuild the same
        // taint from the record.
        if tainted {
            self.tainted = true;
        }
        Ok(deliveries)
    }

    async fn step(
        &mut self,
        step: u32,
        usage: neha::usage::Usage,
        tool_calls: u32,
        skipped: Vec<neha::record::SkippedCall>,
    ) -> Result<(), LoopError> {
        self.log
            .append(vec![self.log.bot_draft(
                EventKind::RunStep,
                json!({
                    "run": self.log.run,
                    "step": step,
                    "usage": usage,
                    "tool_calls": tool_calls,
                    "skipped": skipped,
                }),
            )])
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn reply(
        &mut self,
        step: u32,
        content: Option<String>,
        reasoning: Option<neha_loop::model::ReasoningCapture>,
        calls: Vec<LoopCall>,
        usage: neha::usage::Usage,
        steers: Vec<Id>,
        deliveries: Vec<Id>,
        continuation: Option<neha_loop::Continuation>,
    ) -> Result<(), LoopError> {
        self.call_index.remember(step, &calls);
        let reasoning = match reasoning {
            Some(capture) => {
                let row = if let Some(redactor) = self.reasoning_redactor {
                    redactor.row(capture).await?
                } else {
                    return Err(LoopError::Record(
                        "reasoning cannot be recorded without a redactor".to_owned(),
                    ));
                };
                Some(row)
            }
            None => None,
        };
        let calls: Vec<Value> = calls
            .iter()
            .map(|call| match self.mcp.get(&call.tool) {
                // A call that never runs keeps the name the Model used: its
                // started and finished actions carry no server identity either.
                Some(tool) if call.refused.is_none() => json!({
                    "call": call.call,
                    "tool": tool.tool,
                    "server": tool.server,
                    "model_name": call.tool,
                    "arguments": call.arguments,
                    "refused": call.refused,
                }),
                _ => json!({
                    "call": call.call,
                    "tool": call.tool,
                    "arguments": call.arguments,
                    "refused": call.refused,
                }),
            })
            .collect();
        let mut data = json!({
            "run": self.log.run,
            "step": step,
            "content": content,
            "calls": calls,
            "usage": usage,
            "decision": self.log.decision(),
        });
        if !steers.is_empty() {
            data["consumed_steers"] = json!(steers);
        }
        if !deliveries.is_empty() {
            data["consumed_deliveries"] = json!(deliveries);
        }
        self.log
            .append_reply(
                vec![self.log.bot_draft(EventKind::RunReply, data)],
                step,
                continuation,
                reasoning,
                &self.model_name,
                self.thinking_level,
            )
            .await
    }

    async fn approve(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<neha_loop::Authorization, LoopError> {
        // Listing the Computers a Run may use reads the projection and wakes
        // nothing, so it asks nobody.
        if call.tool == neha_loop::tools::LIST_COMPUTERS {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        if neha_loop::tools::is_space_management(&call.tool) {
            return self
                .approve_space_management(step, call, action, skipped, handoff)
                .await;
        }
        // Loading a skill reads what the Space holds; it touches no Computer
        // and asks nobody.
        if call.tool == neha_loop::tools::SKILL {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // A Handoff is a record operation authorized by its own entry point;
        // it touches no Computer and asks nobody.
        if call.tool == neha_loop::tools::HANDOFF_TO_BOT {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        if neha_loop::tools::is_task(&call.tool) {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // Standing Work is a record operation authorized at its entry point.
        if neha_loop::tools::is_automation(&call.tool) {
            // A Run that read untrusted text asks before it can plant work the
            // User did not ask for. A listing changes nothing and asks nobody.
            if call.tool != neha_loop::tools::AUTOMATION_LIST
                && let Some(wait) = self
                    .tainted_standing_wait(step, call, action, skipped, handoff)
                    .await?
            {
                return Ok(wait);
            }
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // A memory write is a durable instruction. A tainted Run's write is
        // reviewed under Auto review; Standard and Minimal prompts keep their
        // own rules. Asking the User to take control asks nobody's permission:
        // it is already a request to the User, and no lasting rule covers it.
        if call.server.is_none() && neha_loop::tools::is_takeover(&call.tool) {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // A tool an MCP server gives the Bot has its own first-call consent and
        // its own rules, whatever Computer runs the Bot. A call a reply was
        // made for one server may not run on a replacement under the same
        // name: the identity the reply kept must still be the one offering it.
        if let Some(tool) = self.mcp.get(&call.tool).cloned() {
            if !mcp_call_identity_matches(call, &tool) {
                return Ok(neha_loop::Authorization::Refuse(format!(
                    "the MCP server the call was made for no longer offers {:?}",
                    call.tool_name.as_deref().unwrap_or(&call.tool)
                )));
            }
            return approve_mcp(self, step, call, action, &tool, skipped, handoff).await;
        }
        // One Local Computer shows one first-use card. The other Lanes claim
        // behind it and re-read the first-use state after the answer lands.
        let first_use = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state.runs.get(&self.log.run);
            run.and_then(|run| {
                let bot = state.bots.get(&run.bot)?;
                // The card that consumes this claim must be the one for the
                // Computer the call names, not merely the Run's home.
                let computer = crate::bot::computer_access::resolve_tool_target(
                    &state,
                    run,
                    bot,
                    &call.arguments,
                )
                .ok()?;
                let view = state.computers.get(&computer)?;
                (view.kind == "local"
                    && self.log.links().online(computer)
                    && !state.first_use_allowed(bot.id, self.log.acting, computer)
                    && !state.local_run_allowed(self.log.run))
                .then_some((bot.id, self.log.acting, computer))
            })
        };
        let mut claim = match first_use {
            Some(key) => Some(
                self.log
                    .runs()
                    .claim_first_use_with_state(key, self.log.run, self.log.state())
                    .await,
            ),
            None => None,
        };
        // A drain that interrupted the claim (or began during another wait)
        // must not record a card: the next owner asks once. Returning here
        // leaves the Run Running with no ApprovalRequested event.
        if self.log.pod_draining() {
            return Err(LoopError::Draining);
        }
        // The deterministic approval rules run before the Auto-review model,
        // so a refusal the User already made, an SSH host, a draining Worker,
        // or an older channel always wins. The planner marks the cards a
        // review Model may judge: a tainted local mutation, a boundary card
        // for a shared container or an unattended Run, and a routine AskEvery
        // mutation. Every hard red line stays a human card.
        let mut plan = approval::plan_approval_async(&self.log, call).await?;
        // The target may reconnect between the online check and approval: the
        // first pass then sees no FirstUseLocal claim but the planner writes
        // one. Claim now and re-plan under that claim instead of writing an
        // unclaimed card that lets another lane write a second one.
        if claim.is_none()
            && let ApprovalPlan::Wait(card) = &plan
            && card.reason == neha::record::ApprovalReason::FirstUseLocal
        {
            let key = (self.log.bot, self.log.acting, card.computer);
            claim = Some(
                self.log
                    .runs()
                    .claim_first_use_with_state(key, self.log.run, self.log.state())
                    .await,
            );
            // A drain can interrupt the claim while it waits. The invariant
            // above still applies: no card may be written without a claim.
            if self.log.pod_draining() {
                return Err(LoopError::Draining);
            }
            plan = approval::plan_approval_async(&self.log, call).await?;
        }
        let keep_claim = matches!(
            &plan,
            ApprovalPlan::Wait(card) if card.reason == neha::record::ApprovalReason::FirstUseLocal
        );
        if !keep_claim {
            // Drop releases the claim on the Allow/Refuse/other-Wait paths.
            claim = None;
        }
        // A reviewable card is one the deterministic rules wanted to ask
        // about, not a hard red line. Auto mode lets its review Model allow
        // it, and Minimal prompts keeps its own reviewer path; Standard leaves
        // the card to the User.
        let mut review_reason = None;
        if let ApprovalPlan::Wait(card) = &plan
            && card.auto_review
        {
            let mode = self
                .log
                .state()
                .read()
                .ok()
                .map(|state| state.approval_mode(self.log.acting));
            let target = match mode {
                Some(neha::record::ApprovalMode::Auto) => {
                    match crate::bot::run::auto_review::effective_gate(
                        Some(self.log.deps),
                        self.log.acting,
                    )
                    .await
                    {
                        crate::bot::run::auto_review::ApprovalGate::Auto(target) => Some(target),
                        _ => None,
                    }
                }
                // Minimal prompts never skips a taint or boundary card on its
                // own, and a configured reviewer may judge one only where
                // Minimal prompts already trusts the conversation: an
                // attended, solo-owned container. A shared or unattended card
                // stays with its human, exactly as a tainted MCP write does.
                Some(neha::record::ApprovalMode::NeverAsk) => {
                    let may_skip = self.log.state().read().is_ok_and(|state| {
                        state
                            .runs
                            .get(&self.log.run)
                            .is_some_and(|run| approval::minimal_prompts_may_skip(&state, run))
                    });
                    if may_skip {
                        crate::bot::run::auto_review::review_target(Some(self.log.deps))
                            .await
                            .map(Box::new)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(target) = target {
                let decision = crate::bot::run::auto_review::review_call(
                    self.log.deps,
                    &self.log,
                    self.reasoning_redactor,
                    &target,
                    self.meter.as_deref(),
                    &call.tool,
                    None,
                    &call.arguments,
                )
                .await?;
                if decision.allows() {
                    // The model judged the state the call was planned in. A
                    // paused machine, a changed approval mode, a newly added
                    // explicit Ask rule, or a conversation that stopped being
                    // an attended solo one while it thought wins over that
                    // answer: fall through and ask the User.
                    let still_allowed = self.log.state().read().is_ok_and(|state| {
                        let computer = state.computers.get(&card.computer);
                        let policy_holds = !computer.is_some_and(|view| {
                            view.kind == "local"
                                && state.effective_local_execution_policy(view)
                                    == neha::record::LocalExecutionPolicy::Disabled
                        });
                        let mode_holds = mode == Some(state.approval_mode(self.log.acting));
                        let ask_rule_holds = !state.rules_of(self.log.bot).iter().any(|rule| {
                            rule.user == self.log.acting
                                && rule.server.is_none()
                                && rule.tool == call.tool
                                && rule.effect == RuleEffect::Ask
                        });
                        let minimal_holds = mode != Some(neha::record::ApprovalMode::NeverAsk)
                            || state
                                .runs
                                .get(&self.log.run)
                                .is_some_and(|run| approval::minimal_prompts_may_skip(&state, run));
                        policy_holds && mode_holds && ask_rule_holds && minimal_holds
                    });
                    if still_allowed {
                        return Ok(neha_loop::Authorization::Allow(card.dispatched.clone()));
                    }
                } else {
                    review_reason = decision.reason().map(str::to_owned);
                }
            }
        }
        match plan {
            ApprovalPlan::Allow(dispatched) => Ok(neha_loop::Authorization::Allow(dispatched)),
            ApprovalPlan::Refuse(reason) => Ok(neha_loop::Authorization::Refuse(reason)),
            ApprovalPlan::Wait(card) => {
                let index = match self.call_index(step, call) {
                    Ok(index) => index,
                    Err(error) => return Err(error),
                };
                let approval = Id::new();
                let (skill_id, script_name, script_sha256) = card
                    .dispatched
                    .script
                    .as_ref()
                    .map_or((None, None, None), |script| {
                        (
                            Some(script.skill),
                            Some(script.name.clone()),
                            Some(script.sha256.clone()),
                        )
                    });
                // A card that approves a copy records both ends now: the
                // precheck resolved the source when it planned the card, and
                // dispatch copies from that identifier. A Computer renamed
                // while the card waits therefore cannot move the bytes to
                // another host.
                let transfer_from = card.transfer_from;
                let mut data = json!({
                    "approval": approval,
                    "run": self.log.run,
                    "bot": card.bot,
                    "computer": card.computer,
                    "chat": card.chat,
                    "acting": self.log.acting,
                    "action": action,
                    "index": index,
                    "step": step,
                    "call": call.call,
                    "tool": call.tool,
                    "arguments": call.arguments,
                    "summary": approval_summary(call, card.cwd.as_deref(), card.path_style),
                    "reason": card.reason,
                    "ambiguous": card.ambiguous,
                    "skill": skill_id,
                    "script": script_name,
                    "script_sha256": script_sha256,
                    "rule": card.rule,
                    "lasting_scope": card.lasting_scope,
                    "lasting_scope_display": card.lasting_scope_display,
                    "grant_folder": card.grant_folder,
                    "read_grant_folder": card.read_grant_folder,
                    "cwd": card.cwd,
                    "path_style": card.path_style,
                    "cautions": cautions_for_call(&call.tool, &call.arguments),
                    "decision": self.log.decision(),
                    "expires_at": self.log.expires_at().await?,
                });
                if let Some(reason) = &review_reason {
                    data["review_reason"] = json!(reason);
                }
                if let Some(source) = transfer_from {
                    data["transfer_from"] = json!(source);
                }
                // A card about an SSH Computer records the settings it was
                // made for. Dispatch compares the digest with the target as
                // it is then, so a change while the card waited refuses the
                // action instead of reaching another directory or host.
                if let Some(settings) = card.ssh_settings {
                    data["ssh_settings"] = json!(settings);
                }
                // A copy's card records the source end's settings as well:
                // dispatch reads through the source runtime it binds, so the
                // other end must be sealed for the same moment.
                if let Some(settings) = card.transfer_from_settings {
                    data["transfer_from_settings"] = json!(settings);
                }
                add_approval_skips(&mut data, skipped, handoff);
                let drafts = vec![self.log.bot_draft(EventKind::ApprovalRequested, data)];
                self.log.append(drafts).await?;
                if let Some(claim) = claim {
                    claim.keep();
                }

                Ok(neha_loop::Authorization::Wait(card.dispatched))
            }
        }
    }

    async fn authorized_action(
        &mut self,
        action: Id,
        call: &LoopCall,
    ) -> Result<neha_loop::Authorization, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let Some(approval) = state
            .approvals
            .iter()
            .find(|approval| approval.run == self.log.run && approval.action == action)
        else {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        };
        let run = state
            .runs
            .get(&self.log.run)
            .cloned()
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
        let bot = state
            .bots
            .get(&run.bot)
            .cloned()
            .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?;
        let home = crate::bot::computer_access::home_computer(&run, &bot);
        // The answer was given for one Computer. A grant the owner revoked
        // while the card waited must not execute, so the target is checked
        // again under the decision that resumes the action.
        if approval.server.is_none()
            && approval.computer != home
            && crate::bot::computer_access::resolve_run_computer_use(
                &state,
                &run,
                &bot,
                approval.computer,
            ) != Ok(crate::bot::computer_access::ComputerUseKind::Granted)
        {
            return Ok(neha_loop::Authorization::Refuse(
                "the User's Computer Grant was revoked before the action ran".to_owned(),
            ));
        }
        // The owner may pause the machine while the card waits. The answer
        // must not run work the machine now refuses, whatever the card said.
        if approval.server.is_none()
            && let Some(computer) = state.computers.get(&approval.computer)
            && computer.kind == "local"
            && state.effective_local_execution_policy(computer)
                == neha::record::LocalExecutionPolicy::Disabled
        {
            return Ok(neha_loop::Authorization::Refuse(format!(
                "execution on {} is paused, so nothing runs there now",
                computer.name
            )));
        }
        let dispatched_computer = (approval.computer != home).then_some(approval.computer);
        if let Some(server) = approval.server {
            // The answer names one server's tool. The offer must still name
            // that identity: a replay whose call now resolves to another
            // server, or to another tool under the same name, must not run
            // under the answer.
            if call.server.is_some_and(|known| known != server)
                || call
                    .tool_name
                    .as_deref()
                    .is_some_and(|name| name != approval.tool)
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "the answer names a server's tool the call no longer names".to_owned(),
                ));
            }
            let Some(tool) = self.mcp.get(&call.tool) else {
                return Ok(neha_loop::Authorization::Refuse(
                    "the MCP server's tool is no longer offered to this run".to_owned(),
                ));
            };
            if tool.server != server
                || tool.tool != approval.tool
                || !mcp_call_identity_matches(call, tool)
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "the MCP server's tool is no longer the one the answer named".to_owned(),
                ));
            }
            return Ok(neha_loop::Authorization::Allow(neha_loop::Dispatched {
                script: None,
                mcp: Some(neha_loop::McpIdentity {
                    server,
                    tool: approval.tool.clone(),
                }),
                computer: None,
            }));
        }
        let Some(skill) = approval.skill else {
            // A card for a Computer action carries no identity: the recorded
            // action runs the call the record already names.
            return Ok(neha_loop::Authorization::Allow(neha_loop::Dispatched {
                script: None,
                mcp: None,
                computer: dispatched_computer,
            }));
        };
        let trusted = |value: Option<&String>, what: &'static str| {
            value
                .cloned()
                .ok_or_else(|| LoopError::Record(format!("the card names no {what}")))
        };

        Ok(neha_loop::Authorization::Allow(neha_loop::Dispatched {
            script: Some(neha_loop::ScriptIdentity {
                skill,
                name: trusted(approval.script.as_ref(), "script")?,
                sha256: trusted(approval.script_sha256.as_ref(), "digest")?,
            }),
            mcp: None,
            computer: dispatched_computer,
        }))
    }

    async fn action_started(
        &mut self,
        step: u32,
        action: Id,
        tool: String,
        arguments: Value,
        dispatched: &neha_loop::Dispatched,
        skipped: &[neha::record::SkippedCall],
    ) -> Result<(), LoopError> {
        if !self
            .log
            .plane
            .delegated_member_active(self.log.acting)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
        {
            return Err(LoopError::Record(
                "the acting User is no longer a Member of this Space".to_owned(),
            ));
        }
        // The membership check can wait. A drain that began meanwhile must not
        // record an Action that will not run: the reply stays recorded and the
        // new owner replays this call.
        if self.log.pod_draining() {
            return Err(LoopError::Draining);
        }
        let script = dispatched.script.as_ref();
        // A server's tool is recorded by the server's identifier and the
        // tool's original name, never by the name the Model sees.
        let (tool, server) = match &dispatched.mcp {
            Some(mcp) => (mcp.tool.clone(), Some(mcp.server)),
            None => (tool, None),
        };
        // A takeover request is served without a Computer action, and the
        // wait it makes is recorded with the served result. The sentence is
        // kept here so the two events commit together.
        if server.is_none()
            && neha_loop::tools::is_takeover(&tool)
            && let Ok(neha_loop::tools::Call::Space(neha_loop::tools::SpaceCall::Takeover {
                reason,
            })) = neha_loop::tools::parse(&tool, &arguments.to_string())
        {
            self.pending_takeover = Some(reason);
        }
        self.identities.insert(action, (tool.clone(), server));
        self.log
            .append_action_started(vec![self.log.bot_draft(
                EventKind::ActionStarted,
                json!({
                    "run": self.log.run,
                    "step": step,
                    "action": action,
                    "tool": tool,
                    "server": server,
                    "computer": dispatched.computer,
                    "arguments": arguments,
                    "skill": script.map(|script| script.skill),
                    "script": script.map(|script| script.name.as_str()),
                    "script_sha256": script.map(|script| script.sha256.as_str()),
                    "skipped": skipped,
                    "decision": self.log.decision(),
                }),
            )])
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn action_finished(
        &mut self,
        step: u32,
        action: Id,
        tool: String,
        status: ActionStatus,
        output: ToolOutput,
        error: Option<String>,
        picture: Option<Picture>,
        skipped: &[neha::record::SkippedCall],
    ) -> Result<(), LoopError> {
        let status = match status {
            ActionStatus::Succeeded => RecordedActionStatus::Succeeded,
            ActionStatus::Failed => RecordedActionStatus::Failed,
            ActionStatus::TimedOut => RecordedActionStatus::TimedOut,
            ActionStatus::Unknown => RecordedActionStatus::Unknown,
        };
        // The identity is the one this action started with, so two calls to
        // one tool and a call whose server went away still name one action.
        let (tool, server) = match self.identities.get(&action) {
            Some((tool, server)) => (tool.clone(), *server),
            None => match self.mcp.get(&tool) {
                Some(found) => (found.tool.clone(), Some(found.server)),
                None => (tool, None),
            },
        };
        // A result the Run did not write may carry untrusted text from now on;
        // every later call that writes something durable is reviewed.
        if crate::bot::run::auto_review::action_taints(&tool, server) {
            self.tainted = true;
        }
        // The Server answered this Run once; its read-only tools need no
        // second Auto review. Only that path loads the recorded set, so a
        // failure never marks it loaded before the Run is projected.
        if self.trusted_mcp.observe(server, status) {
            self.ensure_trusted_mcp_servers();
        }
        // A picture is stored under its own digest before the result that
        // names it is appended: a record never names bytes the store lacks.
        let image = match picture {
            Some(picture) => Some(
                self.log
                    .blobs()
                    .put_slice(&picture.bytes)
                    .await
                    .map_err(|error| LoopError::Record(error.to_string()))?,
            ),
            None => None,
        };
        // A Card the action's tool made is recorded with the action's result:
        // one append holds the result, the Card's File, and its Message, so a
        // failed append leaves no Card and no orphaned File or Message.
        let mut drafts = self.log.take_card(action);
        drafts.push(self.log.bot_draft(
            EventKind::ActionFinished,
            json!({
                "run": self.log.run,
                "step": step,
                "action": action,
                "tool": tool,
                "server": server,
                "status": status,
                "output": output.text,
                "truncated": output.truncated,
                "omitted_bytes": output.omitted_bytes,
                "shell": output.shell,
                "error": error,
                "image": image,
                "observation_required": self.log.observation_required(),
            }),
        ));
        // A served takeover request records its wait in the same append as
        // its result: a restart between them would lose the Card, and the
        // run's wait must name the request an answer binds to. A refused or
        // failed call clears `pending_takeover` without parking the Run.
        if let Some(text) = self.pending_takeover.take()
            && matches!(status, RecordedActionStatus::Succeeded)
        {
            let request = Id::new();
            let mut data = json!({
                "run": self.log.run,
                "reason": neha::record::RunWaitReason::Takeover,
                "text": text,
                "request": request,
                "decision": self.log.decision(),
            });
            // The calls the step skipped before the request resume at their
            // positions; the wait records them with the served result.
            if !skipped.is_empty() {
                data["skipped"] = json!(skipped);
            }
            drafts.push(
                EventDraft::new(EventKind::RunWaiting, Author::Bot(self.log.bot), data)
                    .acting(self.log.acting),
            );
            self.recorded_takeover_wait = true;
        }
        self.log.append(drafts).await?;
        if !matches!(status, RecordedActionStatus::Succeeded) {
            let status = match status {
                RecordedActionStatus::Failed => crate::metrics::ToolFailureStatus::Failed,
                RecordedActionStatus::TimedOut => crate::metrics::ToolFailureStatus::TimedOut,
                RecordedActionStatus::Unknown => crate::metrics::ToolFailureStatus::Unknown,
                RecordedActionStatus::Succeeded => unreachable!("success was excluded above"),
            };
            crate::metrics::install().tool_failure(&tool, server.is_some(), status);
        }
        Ok(())
    }

    async fn memory(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &MemoryCall,
    ) -> Result<ToolOutput, LoopError> {
        // A Canvas call reads or writes the Group's shared document, which the
        // record already holds; it never plans a memory write. A Canvas read
        // stays inside the Space's trusted circle, so it taints nothing.
        if matches!(request, MemoryCall::CanvasRead | MemoryCall::CanvasEdit(_)) {
            let admission = self.log.plane.context(Id::new());
            return crate::bot::run::canvas::answer(
                &self.log,
                Some(&admission),
                step,
                call,
                request,
            )
            .await;
        }
        // The history and Group tools read the record instead of writing
        // memory, and their answer needs the record reader, not the write
        // lock.
        if matches!(
            request,
            MemoryCall::SearchHistory(_)
                | MemoryCall::ReadHistory(_)
                | MemoryCall::GroupRead(_)
                | MemoryCall::GroupSearch(_)
        ) {
            // A Group or Board read stays inside the Space's trusted circle,
            // so it taints nothing. Only an external result taints.
            return self.history(step, call, request).await;
        }
        // A call the record already answered does not run again: a replay
        // returns the exact text the Model read the first time, even while a
        // freeze would refuse a fresh write.
        if let Some(answer) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(answer));
        }
        // A fresh memory write appends the Bot's own record entry, so it
        // crosses the same write gate as any other Space mutation. `list` is a
        // read and does not. This path does not pass `action_started`, so the
        // gate owns the member check too.
        if matches!(
            request,
            MemoryCall::Remember { .. } | MemoryCall::Forget { .. }
        ) {
            let context = self.log.plane.context(Id::new());
            crate::commands::admit_write_gate(&context, self.log.acting, true, true)
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?;
        }
        // The plan, the write, and its answer hold the Space's write lock, the
        // same one the command surface takes for a memory removal. Two calls
        // that plan from one projection must not both write: the record would
        // hold an event the projection refuses.
        let _write = self.log.locks().approvals().await;
        let plan = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let chat = state
                .runs
                .get(&self.log.run)
                .map(|run| run.chat)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            plan_memory(
                &state,
                self.log.bot,
                self.log.acting,
                chat,
                self.log.run,
                request,
            )
        };
        // A test can hold the planned write against the projection it read,
        // so a command that writes the same entries can be interleaved.
        #[cfg(feature = "test-support")]
        memory_pause::before_append(self.log.bot).await;
        // The entry changes and the answer commit together; a call that
        // changes nothing records its answer alone.
        let (mut drafts, output) = match plan {
            MemoryWrite::Nothing(output) => (Vec::new(), output),
            MemoryWrite::Add { entry, output } => {
                let data = serde_json::to_value(&entry)
                    .map_err(|error| LoopError::Record(error.to_string()))?;
                (
                    vec![self.log.bot_draft(EventKind::MemoryAdded, data)],
                    output,
                )
            }
            MemoryWrite::Remove { drafts, output } => {
                // The removals commit together: a call that names an entry the
                // Bot may not forget writes none of them.
                (drafts, output)
            }
        };
        drafts.push(self.memory_answered(step, call, &output)?);
        self.log.append(drafts).await?;
        // A test can stop the Space after the write committed but before the
        // step finished, so a restart must replay the answer it recorded.
        #[cfg(feature = "test-support")]
        memory_pause::after_append(self.log.bot).await;

        Ok(ToolOutput::full(output))
    }

    async fn memory_approval(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<neha_loop::Authorization, LoopError> {
        if !self.tainted
            || !matches!(
                call.tool.as_str(),
                neha_loop::tools::REMEMBER | neha_loop::tools::FORGET
            )
        {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        let denied = self.log.state().read().is_ok_and(|state| {
            state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments)
        });
        if denied {
            return Ok(neha_loop::Authorization::Refuse(
                "The user denied this action. Do not retry it; continue without it.".to_owned(),
            ));
        }
        let ApprovalGate::Auto(target) =
            crate::bot::run::auto_review::effective_gate(Some(self.log.deps), self.log.acting)
                .await
        else {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        };
        let decision = crate::bot::run::auto_review::review_call(
            self.log.deps,
            &self.log,
            self.reasoning_redactor,
            &target,
            self.meter.as_deref(),
            &call.tool,
            None,
            &call.arguments,
        )
        .await?;
        if decision.allows() {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }

        self.write_review_card(step, call, action, skipped, handoff, decision.reason())
            .await?;
        Ok(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        ))
    }

    async fn memory_refused(
        &mut self,
        step: u32,
        call: &LoopCall,
        answer: String,
    ) -> Result<ToolOutput, LoopError> {
        // A refusal answers a memory tool call too, so it is recorded with the
        // same lock as a write and replayed the same way.
        let _write = self.log.locks().approvals().await;
        if let Some(recorded) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(recorded));
        }
        let draft = self.memory_answered(step, call, &answer)?;
        self.log.append(vec![draft]).await?;

        Ok(ToolOutput::full(answer))
    }

    async fn plan(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &PlanCall,
    ) -> Result<ToolOutput, LoopError> {
        // The plan write holds the Space's write lock, the same one a memory
        // write takes: each record operation is planned and recorded without
        // another one in flight, and the answer is derived from the record.
        let _write = self.log.locks().approvals().await;
        if let Some(recorded) = self.recorded_plan(step, call)? {
            return Ok(ToolOutput::full(recorded));
        }
        let data = RunPlanned {
            run: self.log.run,
            step,
            call: call.call.clone(),
            entries: request.entries.clone(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        self.log
            .append(vec![self.log.bot_draft(EventKind::RunPlanned, data)])
            .await?;

        Ok(ToolOutput::full(neha_loop::tools::plan_output(
            &request.entries,
        )))
    }

    async fn subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &SubagentCall,
    ) -> Result<ToolOutput, LoopError> {
        // The Model reply is already recorded here; a test can stop the Space
        // in this window, before the call records its answer.
        #[cfg(feature = "test-support")]
        subagent_pause::before_call(self.log.bot).await;
        let output = match request {
            SubagentCall::Spawn { title, prompt } => {
                self.spawn_subagent(step, call, title, prompt).await?
            }
            SubagentCall::List { subagent } => self.list_subagents(*subagent).await?,
            SubagentCall::Stop { subagent } => self.stop_subagent(step, call, *subagent).await?,
            SubagentCall::Send { subagent, message } => {
                self.send_subagent(step, call, *subagent, message).await?
            }
        };
        // A Spawn/Send/Stop effect records its answer in the same append as
        // the effect. A list, refusal, or legacy replay has no effect, so the
        // answer is recorded here; recovery then reads the exact text.
        let recorded = self
            .log
            .state()
            .read()
            .ok()
            .and_then(|state| {
                state
                    .subagent_answers
                    .get(&(self.log.run, step, call.call.clone()))
                    .cloned()
            })
            .is_some();
        if !recorded {
            self.record_subagent_answer(step, &call.call, &output.text)
                .await?;
        }
        Ok(output)
    }

    async fn vault(&mut self, step: u32, call: &LoopCall) -> Result<VaultAnswer, LoopError> {
        // The answer, the entry it saves, and the removal it makes hold the
        // Space's write lock, the same one a credential card's submit takes.
        let _write = self.log.locks().approvals().await;
        // A call the record already answered does not run again: a replay
        // returns the exact text the Model read the first time.
        if let Some(answer) = self.recorded_vault_answer(step, call)? {
            return Ok(VaultAnswer::Answered(answer));
        }
        // A request this run made for this call decides the answer: a saved
        // one answers the call, a declined one is refused, and a pending one
        // still waits for the User.
        if let Some(request) = self.vault_request_at(step, call)? {
            return self.answer_vault_request(step, call, &request).await;
        }
        // A call the loop refused is answered with that refusal: the Space
        // never asks for a credential the loop would not run.
        let parsed = match &call.refused {
            Some(refusal) => Err(refusal.clone()),
            None => neha_loop::tools::vault(&call.tool, &call.arguments.to_string()),
        };
        let answer = match parsed {
            Ok(request @ neha_loop::tools::VaultCall::Request { .. }) => {
                if let Some(refusal) = self.request_credential(step, call, &request).await? {
                    refusal
                } else {
                    // The request is recorded; the run waits for the User.
                    return Ok(VaultAnswer::Wait);
                }
            }
            Ok(neha_loop::tools::VaultCall::List) => self.vault_list_answer()?,
            Ok(neha_loop::tools::VaultCall::Delete { name }) => {
                let (mut drafts, answer, writes) = self.delete_credential(&name)?;
                drafts.push(self.vault_answered(step, call, &answer)?);
                self.log.record_with_vault(drafts, writes).await?;
                return Ok(VaultAnswer::Answered(answer));
            }
            Err(refusal) => refusal,
        };
        self.answer_vault_call(step, call, &answer).await?;
        Ok(VaultAnswer::Answered(answer))
    }

    async fn question(&mut self, step: u32, call: &LoopCall) -> Result<QuestionAnswer, LoopError> {
        // A request commits with its Bot Message and Card. The answer lock
        // orders that commit with an answer, a redirect answer, and expiry,
        // which take the same lock before the Bot gate.
        let _write = self.log.locks().approvals().await;
        if let Some(existing) = self.question_at(step, call)? {
            let answer_message = match existing.answer {
                Some(answer_id) => self
                    .log
                    .store()
                    .reader()
                    .steer_messages(existing.chat, vec![answer_id])
                    .await
                    .map_err(|error| LoopError::Record(error.to_string()))?,
                None => crate::store::read::SteerMessages::default(),
            };
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let answer =
                state.question_answer_with(self.log.run, step, &call.call, |answer_id, chat| {
                    answer_message
                        .messages
                        .get(&answer_id)
                        .map(|message| answer_message.model_text(message))
                        .or_else(|| {
                            state
                                .message(answer_id, chat)
                                .map(|message| state.model_text(message))
                        })
                });
            return Ok(match answer {
                Some(answer) => QuestionAnswer::Answered(answer),
                None => QuestionAnswer::Wait,
            });
        }
        let parsed = match &call.refused {
            Some(refusal) => Err(refusal.clone()),
            None => neha_loop::tools::parse(&call.tool, &call.arguments.to_string()),
        };
        let input = match parsed {
            Ok(neha_loop::tools::Call::Question(input)) => input,
            Ok(_) => {
                return Err(LoopError::Record(
                    "ask_user did not parse as a Question".to_owned(),
                ));
            }
            Err(refusal) => return Ok(QuestionAnswer::Answered(refusal)),
        };
        let index = self.call_index(step, call)?;
        let question = Id::new();
        let message = Id::new();
        let requested = QuestionRequested {
            question,
            message,
            run: self.log.run,
            chat: self.log.chat,
            bot: self.log.bot,
            acting: self.log.acting,
            step,
            index,
            call: call.call.clone(),
            input: input.clone(),
            expires_at: self.log.expires_at().await?,
        };
        let data = serde_json::to_value(&requested)
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let card = CardData {
            kind: QUESTION_CARD_KIND.to_owned(),
            file: None,
            input: Some(
                serde_json::to_value(&input)
                    .map_err(|error| LoopError::Record(error.to_string()))?,
            ),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: Some(question),
            task: None,
        };
        let drafts = vec![
            MessageDraft::bot_card(
                self.log.bot,
                self.log.acting,
                self.log.chat,
                message,
                input.text,
                Some(self.log.run),
                card,
            )
            .into_draft(),
            self.log.bot_draft(EventKind::QuestionRequested, data),
        ];
        self.log.append(drafts).await?;

        Ok(QuestionAnswer::Wait)
    }

    async fn load_mcp_tools(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &LoadMcpToolsCall,
    ) -> Result<LoadedMcpTools, LoopError> {
        // A call the record already answered answers from that answer and
        // never writes a second event. The Space rebuilds the schemas from the
        // catalog, so a resumed Run reads the tools it had before the wait.
        if let Some(answer) = self.recorded_answer(step, call)? {
            let tools = self.recorded_loaded_tools(&answer);
            return Ok(LoadedMcpTools {
                text: answer,
                tools,
            });
        }
        let loaded = self.mcp.load(request);
        let draft = self.memory_answered(step, call, &loaded.text)?;
        self.log.append(vec![draft]).await?;
        // Loading a schema asks no approval, starts no action, and leaves the
        // Run's taint unchanged: the Model only learns tool definitions.
        Ok(LoadedMcpTools {
            text: loaded.text,
            tools: loaded.specs,
        })
    }

    async fn compact(
        &mut self,
        _step: u32,
        messages: &[LoopMessage],
        tools: &[neha_loop::model::ToolSpec],
    ) -> Result<Option<neha_loop::Compaction>, LoopError> {
        // A Subagent has no Chat history to compact: its context is only its
        // delegated input, and Phase 1 leaves pruning to the loop.
        if self
            .log
            .state()
            .read()
            .ok()
            .and_then(|state| state.runs.get(&self.log.run).and_then(|run| run.subagent))
            .is_some()
        {
            return Ok(None);
        }
        // A run attempts one compaction: a start-of-run flush that failed
        // after writing notes must not flush the same cut again. Check before
        // taking the slot so an ineligible cut does not consume the attempt.
        if self.log.attempted.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let (chat, bot, thread, cutoff, group) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            let cutoff = run.started.unwrap_or(run.seq);
            // Board compaction must stay within the same Thread.
            let group = crate::state::StateAccess::is_threaded_container(&*state, run.chat);
            let thread = state.run_thread_id(run);
            (run.chat, run.bot, thread, cutoff, group)
        };
        let prior = if group && thread.is_none() {
            None
        } else {
            self.log
                .store()
                .reader()
                .compaction(chat, if group { thread } else { None }, bot)
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?
                .filter(|view| view.bot == bot && view.up_to_seq < cutoff)
        };
        // The prompt's own Chat-history entries carry the cursor each Message
        // was read from, so a cut names the boundary it actually summarizes.
        // The projection is never re-queried to reconstruct the prompt here: a
        // repeated ID's last write can sit outside the Chat or the cutoff, and
        // re-deriving it would shift the prompt indices.
        let visible = self.log.history_cursors.as_slice();
        // The Bot-reply gate keeps the event history: every Bot write in the
        // Thread after the prior summary counts, even when a later human write
        // reuses the same Message ID and the prompt shows only the human row.
        let bot_replied = match prior.as_ref() {
            None => true,
            Some(view) => self
                .log
                .store()
                .reader()
                .bot_replied_since(BotReplyQuery {
                    chat: self.log.chat,
                    thread,
                    after: view.seq,
                    upto: cutoff,
                })
                .await
                .map_err(|error| {
                    LoopError::Record(format!("the Bot reply cannot be read: {error}"))
                })?,
        };
        if !bot_replied {
            return Ok(None);
        }
        // The summary of the Chat's earlier cut (when one exists) precedes the
        // Chat Messages in the prompt. Only that prefix is summarized; every
        // run turn stays in the projection so a resume can rebuild it.
        let first = usize::from(prior.is_some());
        let Some((cut, summarized)) = mid_run_cut(messages, visible, first) else {
            return Ok(None);
        };
        if self.log.attempted.swap(true, Ordering::SeqCst) {
            return Ok(None);
        }
        // The boundary is the summarized prompt entry's own record cursor.
        let up_to_seq = visible[summarized - 1].seq;
        let up_to_at = Some(visible[summarized - 1].at);
        // One silent turn writes what the Bot has not written down; then the
        // summary replaces the Chat history before the cut. A Run that read
        // untrusted external tool output or a tainted Subagent delivery skips silent
        // flush so untrusted text never persists into L0 memory without review.
        if !self.tainted {
            let catalog = self.mcp.prompt_catalog();
            // Prune oversized old tool results only when the input exceeds the
            // Model's budget (e.g. during `context_too_large` recovery); inputs
            // that fit stay byte-identical to preserve the warm prefix cache.
            let flush_messages = neha_loop::prune_for_budget(
                messages,
                tools,
                self.compactor.context_window,
                self.compactor.model_max_output,
            );
            self.log
                .write_notes(&self.compactor, &flush_messages, tools, &catalog)
                .await;
        }
        let Some(summary) = self.compactor.summarize(&messages[1..cut]).await else {
            return Ok(None);
        };
        self.log
            .record_compaction(thread, up_to_seq, summary.clone())
            .await?;
        // The silent turn may have written notes: the next request reads the
        // prompt rebuilt from the record.
        let system = self.refresh_instruction();
        let mut projection = Vec::with_capacity(messages.len() - cut + 2);
        projection.push(summary_message(&summary, up_to_seq, up_to_at));
        projection.extend_from_slice(&messages[cut..]);

        Ok(Some(neha_loop::Compaction {
            system: Some(system),
            messages: projection,
        }))
    }
}

/// Returns the projected deliveries whose current anchor Message still puts
/// them in the parent Run's Thread, as Hot holds them.
///
/// The projection captures a Run's Thread when it is queued, but a Run queued
/// before its anchor Message existed resolves that Thread only once the
/// Message is recorded. Delivery therefore follows the anchor Message's
/// current Thread, exactly like `State::unconsumed_deliveries`.
pub(crate) fn deliveries_in_thread(
    state: &State,
    parent: Id,
    candidates: Vec<RunView>,
    chain: Option<&crate::state::TaskChain>,
    allowed: Option<&std::collections::HashSet<Id>>,
) -> Vec<RunView> {
    let Some(parent) = state.runs.get(&parent) else {
        return Vec::new();
    };
    if parent.subagent.is_some() {
        // A Board Task Thread's answers belong to its binding Run or to the
        // delivery Run that settles it; any other Run leaves them alone.
        return Vec::new();
    }
    let thread = state.run_thread_id(parent);
    let mut deliveries: Vec<RunView> = candidates
        .into_iter()
        .filter_map(|candidate| {
            // Prefer the Hot row if still resident; terminal Subagent Runs leave
            // Hot on eviction and keep their projected row as long as their Bot
            // and Conversation still exist.
            let child = match state.runs.get(&candidate.id) {
                Some(hot) => hot.clone(),
                None => {
                    if !state.bots.contains_key(&candidate.bot)
                        || crate::state::StateAccess::container_kind(&*state, candidate.chat)
                            .is_none()
                    {
                        return None;
                    }
                    candidate
                }
            };
            let child_thread = state.run_thread_id(&child);
            if !(child.bot == parent.bot
                && child.chat == parent.chat
                && child.acting == parent.acting
                && child_thread == thread
                && child.subagent.is_some()
                && child.status.is_terminal()
                && !child.delivered)
            {
                return None;
            }
            // A Board Task Thread hands each result to one owner: the claim
            // reads the results its claim Run spawned, and the Thread stays
            // ordinary after the Task ends while the ended claim's results stay
            // unread. The caller resolved that set with the record.
            if let (Some(chain), Some(allowed)) = (chain, allowed)
                && (!chain.is_complete() || !allowed.contains(&child.id))
            {
                return None;
            }
            Some(child)
        })
        .collect();
    deliveries.sort_by_key(|child| child.seq);
    deliveries
}

impl RunRecorder<'_> {
    /// Reviews a tainted Standing Work write and waits when review asks.
    async fn tainted_standing_wait(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<Option<neha_loop::Authorization>, LoopError> {
        if !self.tainted {
            return Ok(None);
        }
        let denied = self.log.state().read().is_ok_and(|state| {
            state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments)
        });
        if denied {
            return Ok(Some(neha_loop::Authorization::Refuse(
                "The user denied this action. Do not retry it; continue without it.".to_owned(),
            )));
        }
        let mode = self
            .log
            .state()
            .read()
            .ok()
            .map(|state| state.approval_mode(self.log.acting));
        let create_or_update = matches!(
            call.tool.as_str(),
            neha_loop::tools::AUTOMATION_CREATE | neha_loop::tools::AUTOMATION_UPDATE
        );
        // A tainted create or update never runs unasked, whatever the mode:
        // Standard is where the User says "ask me", so it asks even when a
        // review Model is configured. Deleting or pausing an existing
        // Automation keeps its ordinary mode behavior.
        let ask_tainted_write = create_or_update;
        let deps = self.log.deps;
        // Auto review judges a tainted durable write. Minimal prompts has no
        // reviewer of its own, but a tainted create or update still cannot run
        // unasked: a configured reviewer may allow it, and otherwise the card
        // below asks the User. Standard always asks the User directly; it
        // never hands the call to the review Model.
        let target = match mode {
            Some(neha::record::ApprovalMode::Auto) => {
                match crate::bot::run::auto_review::effective_gate(Some(deps), self.log.acting)
                    .await
                {
                    ApprovalGate::Auto(target) => Some(target),
                    _ => None,
                }
            }
            Some(neha::record::ApprovalMode::NeverAsk) if create_or_update => {
                crate::bot::run::auto_review::review_target(Some(deps))
                    .await
                    .map(Box::new)
            }
            _ => None,
        };
        let Some(target) = target else {
            if ask_tainted_write {
                // No reviewer: the User answers the tainted write directly.
                self.write_review_card(step, call, action, skipped, handoff, None)
                    .await?;
                return Ok(Some(neha_loop::Authorization::Wait(
                    neha_loop::Dispatched::default(),
                )));
            }
            return Ok(None);
        };
        let decision = crate::bot::run::auto_review::review_call(
            self.log.deps,
            &self.log,
            self.reasoning_redactor,
            &target,
            self.meter.as_deref(),
            &call.tool,
            None,
            &call.arguments,
        )
        .await?;
        if decision.allows() {
            return Ok(None);
        }

        self.write_review_card(step, call, action, skipped, handoff, decision.reason())
            .await?;
        Ok(Some(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        )))
    }

    /// Writes one Auto review card for a call the reviewer wants the User to
    /// answer, so a durable memory write can still run after an explicit yes.
    async fn write_review_card(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
        reason: Option<&str>,
    ) -> Result<(), LoopError> {
        let (bot, computer, path_style) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            let bot = state
                .bots
                .get(&run.bot)
                .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?;
            let computer = run.computer.unwrap_or(bot.computer);
            (bot.id, computer, self.log.links().path_style(computer))
        };
        let index = self.call_index(step, call)?;
        let approval = Id::new();
        let mut data = json!({
            "approval": approval,
            "run": self.log.run,
            "bot": bot,
            "computer": computer,
            "chat": self.log.chat,
            "acting": self.log.acting,
            "action": action,
            "index": index,
            "step": step,
            "call": call.call,
            "tool": call.tool,
            "arguments": call.arguments,
            "summary": call.tool,
            "reason": neha::record::ApprovalReason::Review,
            "ambiguous": false,
            "rule": null,
            "lasting_scope": null,
            "lasting_scope_display": null,
            "grant_folder": null,
            "cwd": self.log.cwd,
            "path_style": path_style,
            "cautions": Vec::<neha::record::Caution>::new(),
            "decision": self.log.decision(),
            "expires_at": self.log.expires_at().await?,
        });
        if let Some(reason) = reason {
            data["review_reason"] = json!(reason);
        }
        add_approval_skips(&mut data, skipped, handoff);
        self.log
            .append(vec![self.log.bot_draft(EventKind::ApprovalRequested, data)])
            .await?;

        Ok(())
    }

    /// Answers one read-only history or Group call from the record.
    ///
    /// The query runs no lock and no write: it reads the Run's Conversation
    /// through the history reader, and the answer is then recorded like any
    /// other memory answer so a replay reads the same text. The history tools
    /// read at the Run's start cursor and the Group tools at the latest one.
    async fn history(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &MemoryCall,
    ) -> Result<ToolOutput, LoopError> {
        // A call the record already answered does not run again: a replay
        // returns the exact text the Model read the first time.
        if let Some(answer) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(answer));
        }
        let scope = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            HistoryScope::for_run(&state, self.log.run)?
        };
        let answer = answer_history(
            self.log.store(),
            self.log.state(),
            &scope,
            &self.mcp,
            request,
        )
        .await?;
        // The answer commits under the same lock a memory write takes, so two
        // calls can never record two answers for one call.
        let _write = self.log.locks().approvals().await;
        if let Some(recorded) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(recorded));
        }
        // The boundary is checked again under the write lock: a removal that
        // landed while the query ran answers the closed Conversation instead.
        let answer = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            if action::still_allowed(&state, &scope) {
                answer
            } else {
                action::lost_access_answer(&scope)
            }
        };
        let draft = self.memory_answered(step, call, &answer)?;
        self.log.append(vec![draft]).await?;
        // A test can stop the Space after the answer committed but before the
        // step finished, so a restart must replay the answer it recorded.
        #[cfg(feature = "test-support")]
        memory_pause::after_append(self.log.bot).await;

        Ok(ToolOutput::full(answer))
    }

    async fn approve_space_management(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<neha_loop::Authorization, LoopError> {
        let plan = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?
                .clone();
            let bot = state
                .bots
                .get(&run.bot)
                .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?
                .clone();
            if state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments) {
                return Ok(neha_loop::Authorization::Refuse(
                    "You already tried this action and the user denied it. Do not retry it."
                        .to_owned(),
                ));
            }
            if !state.manages_space(run.bot, run.acting) {
                return Ok(neha_loop::Authorization::Refuse(
                    "this Run cannot manage the acting User's Space".to_owned(),
                ));
            }
            // Approval, rules, and the summary read the same typed call the
            // command dispatcher runs. A shape the parser refuses never reaches
            // a classification that could disagree with what would execute.
            let management =
                match neha_loop::tools::space_management_call(&call.tool, &call.arguments) {
                    Ok(management) => management,
                    Err(error) => {
                        return Ok(neha_loop::Authorization::Refuse(format!(
                            "these Space management arguments are not valid: {error}"
                        )));
                    }
                };
            if let neha_loop::tools::SpaceManagementCall::DeleteBot { bot } = management
                && bot == run.bot
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "a Bot cannot delete the Bot running this call".to_owned(),
                ));
            }
            if management.is_read() {
                return Ok(neha_loop::Authorization::Allow(
                    neha_loop::Dispatched::default(),
                ));
            }
            let attended = state.attended_for_management(&run);
            // A private Chat is where a person watches the Run. A Group is
            // not: another member may read or steer what the Bot is about to
            // change, so its routine organization asks even when the owner is
            // the acting User.
            let private_chat = crate::state::StateAccess::container_kind(&*state, run.chat)
                == Some(crate::state::ContainerKind::Chat);
            // Minimal prompts skips routine organization only where a person
            // is watching: an attended private Chat. A Group Run keeps its
            // SpaceManagement cards, so a Group Bot cannot quietly create or
            // change Bots on the owner's behalf.
            let may_skip = approval::minimal_prompts_may_skip(&state, &run);
            let risk = neha_loop::tools::space_management_risk(
                &management,
                attended,
                named_bots_owned(&state, run.acting, &management),
            );
            let always_asks = neha_loop::tools::space_management_always_asks(&management);
            let rules_may_cover = neha_loop::tools::space_management_rule_may_cover(&management);
            // A one-shot card cannot be covered by a rule, and a boundary
            // action asks whatever rules exist. A Model or thinking change
            // keeps only the Ask rules, so a tool-wide Allow given for a
            // rename never covers it. Every other write reads the ordinary
            // tool-wide Allow and Ask rules.
            let matching: Vec<RuleView> = if always_asks {
                Vec::new()
            } else {
                state
                    .rules_of(bot.id)
                    .into_iter()
                    .filter(|rule| rule.user == self.log.acting && rule.tool == call.tool)
                    .filter(|rule| {
                        rule_matches_at_for(
                            rule,
                            call,
                            self.log.cwd.as_deref(),
                            None,
                            neha::folder::PathStyle::Posix,
                        )
                    })
                    .filter(|rule| rules_may_cover || rule.effect == RuleEffect::Ask)
                    .cloned()
                    .collect()
            };
            let decision = decisive_rule(&matching);
            let decided_allow = decision == Some(Decision::Allow);
            let tainted = self.tainted;
            let approval_mode = state.approval_mode(self.log.acting);
            // A routine write runs by itself only in the private Chat where a
            // person chose it. In a Group or on the Board every management
            // write raises its card; a lasting Allow rule the User wrote still
            // answers later cards. A tainted Run never runs a management
            // write silently: external text must not change the Space without
            // review.
            let runs = matches!(risk, neha_loop::tools::SpaceManagementRisk::Allow)
                && private_chat
                && !tainted
                && decision != Some(Decision::Wait);
            // Minimal prompts skips routine organization, never a boundary
            // action (delete, instructions, grants, adding people) or an Ask
            // rule the User wrote. A tainted Run keeps review or a card
            // instead of the skip. Space management is not a Computer action:
            // a threaded container keeps its card even when its owner is the
            // only member, because no person is watching a Group or Board.
            let never_ask = attended
                && private_chat
                && may_skip
                && !always_asks
                && approval_mode == neha::record::ApprovalMode::NeverAsk
                && !tainted
                && decision != Some(Decision::Wait);
            // A lasting Allow rule answers a card an attended Run raised, but
            // a Run no User started asks every management write: an automation
            // never quietly creates Bots or changes configuration. A tainted
            // Run keeps the review path even under a lasting Allow, because
            // injected text must not reuse consent the User gave a clean Run.
            if runs || never_ask || (attended && !always_asks && decided_allow && !tainted) {
                return Ok(neha_loop::Authorization::Allow(
                    neha_loop::Dispatched::default(),
                ));
            }
            // A card that exists only because of the taint offers no lasting
            // answer: injected text must not turn one review into standing
            // consent. A boundary action never offered one anyway.
            let tainted_card = tainted && !always_asks;
            let lasting_scope = if always_asks || !attended || tainted_card {
                None
            } else {
                neha_loop::tools::space_management_lasting_scope(&management)
            };
            let ask_rule = matching
                .iter()
                .find(|rule| rule.effect == RuleEffect::Ask)
                .map(|rule| rule.rule);
            // Auto may judge a routine management write in a Run no User
            // started, and in any tainted Run: a tainted Run asks for every
            // management write, or lets the configured reviewer judge a
            // routine one. A boundary action, a write that adds people or
            // widens access, and an Ask rule the User wrote stay human.
            let reviewable = (!attended || tainted)
                && !always_asks
                && ask_rule.is_none()
                && management_reviewable(&state, self.log.acting, &management);
            (
                run,
                bot,
                lasting_scope,
                ask_rule,
                space_management_summary(&state, self.log.acting, &management),
                reviewable,
                approval_mode,
            )
        };
        let (run, bot, lasting_scope, rule, summary, reviewable, approval_mode) = plan;
        let mut review_reason = None;
        // Auto review judges a routine management write when the User chose
        // Auto. Minimal prompts has no reviewer of its own, but a tainted Run
        // under it still cannot run a management write silently: a configured
        // reviewer may allow it, and otherwise the card below asks. Standard
        // always asks the User directly.
        let target = if reviewable {
            match approval_mode {
                neha::record::ApprovalMode::Auto => {
                    match crate::bot::run::auto_review::effective_gate(
                        Some(self.log.deps),
                        self.log.acting,
                    )
                    .await
                    {
                        ApprovalGate::Auto(target) => Some(target),
                        _ => None,
                    }
                }
                neha::record::ApprovalMode::NeverAsk if self.tainted => {
                    crate::bot::run::auto_review::review_target(Some(self.log.deps))
                        .await
                        .map(Box::new)
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(target) = target {
            let decision = crate::bot::run::auto_review::review_call(
                self.log.deps,
                &self.log,
                self.reasoning_redactor,
                &target,
                self.meter.as_deref(),
                &call.tool,
                None,
                &call.arguments,
            )
            .await?;
            if decision.allows() {
                let stale = self.log.state().read().map_or(true, |state| {
                    state.approval_mode(self.log.acting) != approval_mode
                        || state.rules_of(bot.id).iter().any(|rule| {
                            rule.user == self.log.acting
                                && rule.tool == call.tool
                                && rule.effect == RuleEffect::Ask
                        })
                });
                if !stale {
                    return Ok(neha_loop::Authorization::Allow(
                        neha_loop::Dispatched::default(),
                    ));
                }
            } else {
                review_reason = decision.reason().map(str::to_owned);
            }
        }
        let index = self.call_index(step, call)?;
        let approval = Id::new();
        let mut data = json!({
            "approval": approval,
            "run": self.log.run,
            "bot": bot.id,
            "computer": run.computer.unwrap_or(bot.computer),
            "chat": run.chat,
            "acting": self.log.acting,
            "action": action,
            "index": index,
            "step": step,
            "call": call.call,
            "tool": call.tool,
            "arguments": call.arguments,
            "summary": summary,
            // Every Space management write keeps this reason: the answerability
            // rule and the push audience identify a management card by it. A
            // "Review" card is the user-facing meaning of asking, not a reason
            // value; the taint is what forced the card, not what kind it is.
            "reason": ApprovalReason::SpaceManagement,
            "ambiguous": false,
            "skill": null,
            "script": null,
            "script_sha256": null,
            "rule": rule,
            "lasting_scope": lasting_scope,
            "lasting_scope_display": lasting_scope,
            "grant_folder": null,
            "cwd": self.log.cwd,
            "path_style": self
                .log.links()
                .path_style(run.computer.unwrap_or(bot.computer)),
            "cautions": Vec::<Caution>::new(),
            "decision": self.log.decision(),
            "expires_at": self.log.expires_at().await?,
        });
        if let Some(reason) = review_reason {
            data["review_reason"] = json!(reason);
        }
        add_approval_skips(&mut data, skipped, handoff);
        let drafts = vec![self.log.bot_draft(EventKind::ApprovalRequested, data)];
        self.log.append(drafts).await?;
        Ok(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        ))
    }

    /// Returns the answer the record keeps for one memory call, when it has
    /// one. A replay returns it instead of running the call again.
    pub(super) fn recorded_answer(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<String>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .memory_answer(self.log.run, step, &call.call)
            .map(str::to_owned))
    }

    /// Returns the schemas one recorded `load_mcp_tools` answer names.
    ///
    /// A tool the catalog no longer offers is skipped: the answer stays the
    /// text the Model read, and the run does not fail over a stale entry.
    fn recorded_loaded_tools(&self, answer: &str) -> Vec<neha_loop::ToolSpec> {
        serde_json::from_str::<Value>(answer)
            .ok()
            .and_then(|value| value.get("loaded").cloned())
            .and_then(|loaded| loaded.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|name| self.mcp.spec(name))
            .collect()
    }

    /// Returns the answer the record keeps for one plan call, when it wrote
    /// one. A replay returns it instead of writing the plan again.
    pub(super) fn recorded_plan(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<String>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .plan_write(self.log.run, step, &call.call)
            .map(neha_loop::tools::plan_output))
    }

    /// Returns the answer the record keeps for one Vault call, when it has
    /// one. A replay returns it instead of running the call again.
    pub(super) fn recorded_vault_answer(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<String>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .vault_answer(self.log.run, step, &call.call)
            .map(str::to_owned))
    }

    /// Returns the credential request this run made for one call, if any.
    pub(super) fn vault_request_at(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<VaultRequestView>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .vault_requests
            .values()
            .find(|request| {
                request.run == self.log.run && request.step == step && request.call == call.call
            })
            .cloned())
    }

    /// Returns the Question this run made for one call, if any.
    fn question_at(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<crate::state::QuestionView>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .questions
            .values()
            .find(|question| {
                question.run == self.log.run && question.step == step && question.call == call.call
            })
            .cloned())
    }

    /// Answers one Vault call from the request it already made.
    pub(super) async fn answer_vault_request(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &VaultRequestView,
    ) -> Result<VaultAnswer, LoopError> {
        if request.expired {
            let answer = "expired".to_owned();
            self.answer_vault_call(step, call, &answer).await?;
            return Ok(VaultAnswer::Answered(answer));
        }
        // A decline ends the card and resumes the Run; the Bot's call reads the
        // refusal and continues.
        if request.declined {
            let answer = format!(
                "The user declined to provide the credential \"{}\".",
                request.name
            );
            self.answer_vault_call(step, call, &answer).await?;
            return Ok(VaultAnswer::Answered(answer));
        }
        // A grant names the entry the User authorized, never the name the card
        // asked for: the Bot receives that entry's own name and values.
        if let Some(entry) = request.granted_entry {
            let granted = {
                let state = self
                    .log
                    .state()
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                state.vault_entry(entry).map(Self::listed_credential)
            };
            let Some(granted) = granted else {
                return Err(LoopError::Record(
                    "the granted Vault entry is gone".to_owned(),
                ));
            };
            let answer = granted_output(&granted);
            self.answer_vault_call(step, call, &answer).await?;
            return Ok(VaultAnswer::Answered(answer));
        }
        if !request.saved {
            return Ok(VaultAnswer::Wait);
        }
        // A structured entry answers with its variables and public values; the
        // legacy single value keeps the answer every earlier record holds.
        let answer = if request.entry_schema().is_some() {
            let saved = {
                let state = self
                    .log
                    .state()
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                state
                    .vault_entry(request.request)
                    .map(Self::listed_credential)
            };
            match saved {
                Some(saved) => granted_output(&saved),
                None => neha_loop::tools::request_output(&request.name),
            }
        } else {
            neha_loop::tools::request_output(&request.name)
        };
        self.answer_vault_call(step, call, &answer).await?;

        Ok(VaultAnswer::Answered(answer))
    }

    /// Returns one Vault entry as the Bot's tools name it.
    fn listed_credential(view: &crate::state::VaultView) -> ListedCredential {
        ListedCredential {
            name: view.name.clone(),
            label: view.label.clone(),
            template: view.template,
            hint: view.hint.clone(),
            values: view.values.clone().unwrap_or_default(),
            variables: view.variables(),
        }
    }

    /// Plans one credential request, records it, and returns a refusal when
    /// the request cannot be made.
    pub(super) async fn request_credential(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &neha_loop::tools::VaultCall,
    ) -> Result<Option<String>, LoopError> {
        let neha_loop::tools::VaultCall::Request {
            label,
            purpose,
            kind,
            name,
            replace,
            ephemeral_only,
            template,
            schema,
            defaults,
        } = request
        else {
            return Err(LoopError::Record(
                "a credential request is not a request".to_owned(),
            ));
        };
        let request_id = Id::new();
        let derived_name = match name {
            Some(name) => name.clone(),
            None if *ephemeral_only => {
                let suffix: String = request_id
                    .to_string()
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(12)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                format!("once-{suffix}")
            }
            None => {
                return Ok(Some(
                    "request_credential needs a name unless ephemeral_only is true".to_owned(),
                ));
            }
        };
        let (label, purpose, name) = (label.as_str(), purpose.as_str(), derived_name.as_str());
        let (kind, replace, ephemeral_only) = (*kind, *replace, *ephemeral_only);
        let replaced = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            match plan_credential_request(
                &state,
                self.log.acting,
                self.log.bot,
                kind,
                name,
                label,
                purpose,
                replace,
                ephemeral_only,
                *template,
                schema.as_ref(),
                defaults.as_ref(),
            ) {
                Ok(replaced) => replaced,
                Err(refusal) => return Ok(Some(refusal)),
            }
        };
        let index = self.call_index(step, call)?;
        let request = request_id;
        // The request names the call it answers and the entry it replaces; the
        // projection records the run as waiting for the User.
        // A schema without a template is the custom one; the event names both
        // the way its own validation asks.
        let (template, schema) = match (template, schema) {
            (Some(template), schema) => (Some(*template), (*schema).clone()),
            (None, Some(schema)) => (Some(VaultTemplate::Custom), Some((*schema).clone())),
            (None, None) => (None, None),
        };
        let structured =
            template.is_some() || schema.is_some() || defaults.is_some() || ephemeral_only;
        let mut data = json!({
            "request": request,
            "run": self.log.run,
            "chat": self.log.chat,
            "bot": self.log.bot,
            "acting": self.log.acting,
            "step": step,
            "index": index,
            "call": call.call,
            "kind": kind,
            "name": name,
            "label": label,
            "purpose": purpose,
            "replace": replaced,
            "expires_at": self.log.expires_at().await?,
        });
        if structured {
            data["template"] = json!(template);
            data["schema"] = json!(schema);
            data["defaults"] = json!(defaults);
            if ephemeral_only {
                data["ephemeral_only"] = json!(true);
            }
        }
        let mut draft = self.log.bot_draft(EventKind::VaultRequested, data);
        if structured {
            draft = draft.at_version(2);
        }
        let drafts = vec![draft];
        self.log.append(drafts).await?;

        Ok(None)
    }

    /// Returns the answer to one `list_credentials` call.
    pub(super) fn vault_list_answer(&self) -> Result<String, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let entries: Vec<ListedCredential> = state
            .usable_vault_entries(self.log.acting, self.log.bot, Some(self.log.run))
            .into_iter()
            .map(Self::listed_credential)
            .collect();

        Ok(neha_loop::tools::list_output(&entries))
    }

    /// Plans one `delete_credential` call: its removal event and its answer,
    /// or the refusal when the Bot may not use that entry.
    pub(super) fn delete_credential(
        &self,
        name: &str,
    ) -> Result<(Vec<EventDraft>, String, Vec<VaultValueWrite>), LoopError> {
        let entry = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state
                .usable_vault_entries(self.log.acting, self.log.bot, Some(self.log.run))
                .into_iter()
                // A one-off grant admits the entry to this Run; it does not
                // give the Bot the entry, so it may not delete it.
                .filter(|entry| entry.bots.allows(self.log.bot))
                .find(|entry| entry.name == name)
                .map(|entry| entry.entry)
        };
        let Some(entry) = entry else {
            return Ok((
                Vec::new(),
                format!("The Vault holds no entry named \"{name}\" that you may forget."),
                Vec::new(),
            ));
        };
        let draft = self
            .log
            .bot_draft(EventKind::VaultRemoved, json!({"entry": entry}));

        Ok((
            vec![draft],
            format!("Forgot the Vault entry \"{name}\"."),
            vec![VaultValueWrite::Delete { entry }],
        ))
    }

    /// Appends the answer one Vault tool call gives its Bot.
    pub(super) async fn answer_vault_call(
        &mut self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<(), LoopError> {
        let draft = self.vault_answered(step, call, answer)?;
        self.log.append(vec![draft]).await
    }

    /// Returns the event that records one Vault call's answer.
    pub(super) fn vault_answered(
        &self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<EventDraft, LoopError> {
        Ok(self.log.bot_draft(
            EventKind::VaultAnswered,
            json!({
                "run": self.log.run,
                "step": step,
                "call": call.call,
                "answer": answer,
            }),
        ))
    }

    /// Returns the event that records one memory call's answer.
    pub(super) fn memory_answered(
        &self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<EventDraft, LoopError> {
        let data = MemoryAnswered {
            run: self.log.run,
            step,
            call: call.call.clone(),
            answer: answer.to_owned(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;

        Ok(self.log.bot_draft(EventKind::MemoryAnswered, data))
    }

    /// Returns the call's position among the calls of its step.
    ///
    /// The loop keeps each step's call identifiers distinct, so the position
    /// is exact; the record uses it to resume at the same call.
    pub(super) fn call_index(&self, step: u32, call: &LoopCall) -> Result<u32, LoopError> {
        self.call_index.position(step, call)
    }

    /// Spawns one Subagent and returns the answer the Model reads.
    async fn spawn_subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        title: &str,
        prompt: &str,
    ) -> Result<ToolOutput, LoopError> {
        let parent = self.log.run;
        let child_run = subagent_run_id(parent, step, &call.call);
        let subagent = subagent_id(parent, step, &call.call);
        let (chat, bot, message, session_time_zone) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&parent)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            if run.subagent.is_some() {
                return Ok(ToolOutput::full(
                    "A Subagent cannot spawn another Subagent.".to_owned(),
                ));
            }
            // A Task's Run spawns Subagents only while it still carries the
            // Task's claim: a released or failed Task has no lane left to
            // deliver into, and an ordinary Run of the Thread may not derive
            // while a Task is bound.
            if !state.may_derive_subagent(run) {
                return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
            }
            if let Some(child) = state.runs.get(&child_run) {
                return Ok(ToolOutput::full(
                    json!({"subagent": child.subagent, "status": child.status}).to_string(),
                ));
            }
            (
                run.chat,
                run.bot,
                run.message,
                run.session_time_zone.clone(),
            )
        };
        if let Some(child) = self
            .log
            .store()
            .reader()
            .run_by_id(child_run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
        {
            return Ok(ToolOutput::full(
                json!({"subagent": child.subagent, "status": child.status}).to_string(),
            ));
        }
        let data = queued_subagent(
            child_run,
            chat,
            bot,
            message,
            session_time_zone,
            subagent,
            title.to_owned(),
            parent,
            prompt.to_owned(),
        );
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        let answer = json!({"subagent": subagent, "status": "queued"}).to_string();
        let recorded = self
            .log
            .append_subagent(
                parent,
                None,
                vec![
                    self.log.bot_draft(EventKind::RunQueued, data),
                    self.subagent_answer_draft(step, &call.call, &answer)?,
                ],
            )
            .await?;
        if !recorded {
            // The claim moved while the drafts were built. The tool call is
            // answered with a refusal instead of starting an orphan lane.
            return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
        }
        self.log
            .deps
            .plane
            .runs
            .enqueue_deps(self.log.deps, self.log.bot);

        Ok(ToolOutput::full(answer))
    }

    /// Builds the event that records one Subagent call's exact answer.
    fn subagent_answer_draft(
        &self,
        step: u32,
        call: &str,
        answer: &str,
    ) -> Result<EventDraft, LoopError> {
        let data = neha::record::SubagentAnswered {
            run: self.log.run,
            step,
            call: call.to_owned(),
            answer: answer.to_owned(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        Ok(self.log.bot_draft(EventKind::SubagentAnswered, data))
    }

    /// Records the exact answer of one Subagent tool call.
    async fn record_subagent_answer(
        &mut self,
        step: u32,
        call: &str,
        answer: &str,
    ) -> Result<(), LoopError> {
        let data = neha::record::SubagentAnswered {
            run: self.log.run,
            step,
            call: call.to_owned(),
            answer: answer.to_owned(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        self.log
            .append(vec![self.log.bot_draft(EventKind::SubagentAnswered, data)])
            .await
    }

    /// Continues one Subagent with a follow-up request.
    async fn send_subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        subagent: Id,
        message: &str,
    ) -> Result<ToolOutput, LoopError> {
        let parent = self.log.run;
        let child_run = subagent_run_id(parent, step, &call.call);
        let (chat, bot, acting, thread, parent_time_zone) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&parent)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            if run.subagent.is_some() {
                return Ok(ToolOutput::full(
                    "A Subagent cannot send to another Subagent.".to_owned(),
                ));
            }
            if !state.may_derive_subagent(run) {
                return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
            }
            if let Some(existing) = state.runs.get(&child_run) {
                return Ok(ToolOutput::full(
                    json!({"subagent": subagent, "status": existing.status}).to_string(),
                ));
            }
            (
                run.chat,
                run.bot,
                run.acting,
                state.run_thread_id(run),
                run.session_time_zone.clone(),
            )
        };
        if let Some(existing) = self
            .log
            .store()
            .reader()
            .run_by_id(child_run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
        {
            return Ok(ToolOutput::full(
                json!({"subagent": subagent, "status": existing.status}).to_string(),
            ));
        }
        let latest = {
            let projected = self
                .log
                .store()
                .reader()
                .subagent_runs(crate::store::read::SubagentQuery {
                    chat: Some(chat),
                    bot: Some(bot),
                    acting: Some(acting),
                    subagent: Some(subagent),
                    thread: Some(thread),
                    limit: Some(1),
                    active_only: false,
                })
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?
                .runs
                .into_iter()
                .max_by_key(|run| run.seq);
            match projected {
                Some(meta) => {
                    let hot = self
                        .log
                        .state()
                        .read()
                        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?
                        .runs
                        .get(&meta.id)
                        .cloned();
                    match hot {
                        Some(run) => Some(run),
                        None => self
                            .log
                            .store()
                            .reader()
                            .run_by_id(meta.id)
                            .await
                            .map_err(|error| LoopError::Record(error.to_string()))?,
                    }
                }
                None => {
                    let state =
                        self.log.state().read().map_err(|_| {
                            LoopError::Record("the Space state is locked".to_owned())
                        })?;
                    subagent_latest_run(&state, bot, chat, acting, parent, subagent)
                }
            }
        };
        let Some(latest) = latest else {
            return Ok(ToolOutput::full(
                "No such Subagent belongs to this Conversation.".to_owned(),
            ));
        };
        let (anchor, title, session_time_zone) = (
            latest.message,
            latest
                .subagent_title
                .clone()
                .unwrap_or_else(|| "Subagent".to_owned()),
            latest.session_time_zone.clone().or(parent_time_zone),
        );
        let data = queued_subagent(
            child_run,
            chat,
            bot,
            anchor,
            session_time_zone,
            subagent,
            title,
            parent,
            message.to_owned(),
        );
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        let answer = json!({"subagent": subagent, "status": "queued"}).to_string();
        let recorded = self
            .log
            .append_subagent(
                parent,
                Some(subagent),
                vec![
                    self.log.bot_draft(EventKind::RunQueued, data),
                    self.subagent_answer_draft(step, &call.call, &answer)?,
                ],
            )
            .await?;
        if !recorded {
            // The claim moved while the drafts were built. The tool call is
            // answered with a refusal instead of starting an orphan lane.
            return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
        }
        self.log
            .deps
            .plane
            .runs
            .enqueue_deps(self.log.deps, self.log.bot);

        Ok(ToolOutput::full(answer))
    }

    /// Lists the Conversation's Subagents, or reads one in detail.
    async fn list_subagents(&mut self, one: Option<Id>) -> Result<ToolOutput, LoopError> {
        let parent = self
            .log
            .store()
            .run_identity(self.log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
            .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
        let batch = self
            .log
            .store()
            .subagent_runs(crate::store::read::SubagentQuery {
                chat: Some(self.log.chat),
                bot: Some(self.log.bot),
                acting: Some(self.log.acting),
                thread: Some(parent.thread),
                ..Default::default()
            })
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        // A detail read answers with the Subagent's output or error. It taints
        // the Run only while that child's durable flag says it read external
        // text; a plain list, or a clean child, taints nothing. The answer
        // carries the same flag, so a replay rebuilds the decision.
        if let Some(id) = one {
            let runs = batch
                .runs
                .iter()
                .filter(|run| run.subagent == id)
                .collect::<Vec<_>>();
            if select_subagent_record(&runs).is_some_and(|child| child.tainted != Some(false)) {
                self.tainted = true;
            }
        }
        Ok(ToolOutput::full(subagent_catalog_answer(&batch.runs, one)))
    }

    /// Stops one Subagent's latest Run.
    async fn stop_subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        subagent: Id,
    ) -> Result<ToolOutput, LoopError> {
        let parent = self
            .log
            .store()
            .run_identity(self.log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
            .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
        if parent.subagent.is_some() {
            return Ok(ToolOutput::full(
                "A Subagent cannot stop another Subagent.".to_owned(),
            ));
        }
        let bot = parent.bot;
        let _gate = self.log.runs().gate(bot).await;
        let batch = self
            .log
            .store()
            .subagent_runs(crate::store::read::SubagentQuery {
                chat: Some(parent.chat),
                bot: Some(bot),
                acting: Some(parent.acting),
                subagent: Some(subagent),
                thread: Some(parent.thread),
                active_only: true,
                ..Default::default()
            })
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let latest = if let Some(latest) = batch.runs.iter().max_by_key(|run| run.seq) {
            latest.clone()
        } else {
            let latest = self
                .log
                .store()
                .subagent_runs(crate::store::read::SubagentQuery {
                    chat: Some(parent.chat),
                    bot: Some(bot),
                    acting: Some(parent.acting),
                    subagent: Some(subagent),
                    thread: Some(parent.thread),
                    limit: Some(1),
                    ..Default::default()
                })
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?;
            let Some(latest) = latest.runs.into_iter().next() else {
                return Ok(ToolOutput::full(
                    "No such Subagent belongs to this Conversation.".to_owned(),
                ));
            };
            latest
        };
        let active_ids = batch.runs.iter().map(|run| run.id).collect::<Vec<_>>();
        // Each target is checked against the caller's own claim: a Task's
        // child answers only to the Task's claim, and an ordinary lane never
        // to a Task's Run.
        if !self.log.may_stop_lanes(&active_ids).await? {
            return Ok(ToolOutput::full(NOT_YOUR_LANE.to_owned()));
        }
        let stopped = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let runs = active_ids
                .iter()
                .filter_map(|id| state.runs.get(id))
                .cloned()
                .collect::<Vec<_>>();
            crate::bot::commands::subagents::stop_drafts(
                &state,
                subagent,
                bot,
                parent.chat,
                parent.acting,
                &runs,
            )
        };
        let Some(stopped) = stopped else {
            return Ok(ToolOutput::full(
                json!({"subagent": subagent, "status": latest.status}).to_string(),
            ));
        };
        let answer = stopped.answer.clone();
        let runs = stopped.runs;
        let mut drafts = stopped.drafts;
        drafts.push(self.subagent_answer_draft(step, &call.call, &answer)?);
        let command = Id::new();
        self.log
            .record_locked(AppendRequest::new(
                command,
                format!("run.record:{command}"),
                drafts,
            ))
            .await?;
        for run in runs {
            self.log.runs().release_first_use_for_run(run);
        }
        self.log
            .deps
            .plane
            .runs
            .wake_queued_subagents(self.log.deps, bot, None);
        Ok(ToolOutput::full(answer))
    }
}

/// The deterministic Run a parent tool call creates for one Subagent.
pub(crate) fn subagent_run_id(parent: Id, step: u32, call: &str) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"subagent-run",
            parent.as_uuid().as_bytes(),
            &step.to_be_bytes(),
            call.as_bytes(),
        ],
    )
}

/// The deterministic identity of the Subagent one parent tool call creates.
pub(crate) fn subagent_id(parent: Id, step: u32, call: &str) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"subagent",
            parent.as_uuid().as_bytes(),
            &step.to_be_bytes(),
            call.as_bytes(),
        ],
    )
}

/// Builds the `RunQueued` record of one Subagent Run.
///
/// Spawning and continuing a Subagent queue the same Run shape; only the
/// Message it answers, its title, and the input differ between the two.
// The record's fields are the wire contract; grouping them would add a type
// that only forwards back into this constructor.
#[allow(clippy::too_many_arguments)]
fn queued_subagent(
    run: Id,
    chat: Id,
    bot: Id,
    message: Id,
    session_time_zone: Option<String>,
    subagent: Id,
    title: String,
    parent: Id,
    input: String,
) -> neha::record::RunQueued {
    neha::record::RunQueued {
        run,
        chat,
        bot,
        command: run,
        message,
        settles_command: false,
        allow_silent: true,
        origin: neha::record::RunOrigin::Subagent,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone,
        subagent: Some(subagent),
        subagent_title: Some(title),
        subagent_parent: Some(parent),
        input: Some(input),
    }
}

/// Checks one credential request against the acting User's Vault.
///
/// It returns the entry the request replaces when the name is taken and the
/// request replaces it. The rules are the ones the projection enforces too:
/// a usable kind, the name and text bounds, and one pending request per name.
/// A taken name or a full Vault is not a refusal: the card is the User's chance
/// to reuse an entry or to save a one-off value, and `vault_submit` refuses only
/// a persistent save that would cross the entry limit. The refusal text is the
/// Model's own tool error.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_credential_request(
    state: &State,
    acting: Id,
    bot: Id,
    kind: VaultKind,
    name: &str,
    label: &str,
    purpose: &str,
    replace: bool,
    ephemeral_only: bool,
    template: Option<VaultTemplate>,
    schema: Option<&VaultSchema>,
    defaults: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
) -> Result<Option<Id>, String> {
    check_kind_usable(kind).map_err(|error| error.to_string())?;
    check_name(name).map_err(|error| error.to_string())?;
    check_label(label).map_err(|error| error.to_string())?;
    check_hint(purpose).map_err(|error| error.to_string())?;
    if ephemeral_only && replace {
        return Err("a one-off credential request cannot replace a saved entry".to_owned());
    }
    // A built-in template is its own schema; a custom one carries the schema
    // the caller declares. Neither names the other's fields.
    let (_template, _schema, resolved) = match (template, schema) {
        (Some(VaultTemplate::Custom), Some(schema)) => (
            Some(VaultTemplate::Custom),
            Some(schema.clone()),
            Some(schema.clone()),
        ),
        (Some(VaultTemplate::Custom), None) => {
            return Err("a custom credential request names the fields it declares".to_owned());
        }
        (Some(_), Some(_)) => {
            return Err("a built-in credential template names its fields itself".to_owned());
        }
        (Some(template), None) => (Some(template), None, template.schema()),
        (None, Some(schema)) => (
            Some(VaultTemplate::Custom),
            Some(schema.clone()),
            Some(schema.clone()),
        ),
        (None, None) => (None, None, None),
    };
    // A name derives the variables its secrets arrive in: a name that would
    // shadow a reserved variable could never be delivered.
    if let Some(schema) = &resolved {
        schema.check().map_err(|error| error.to_string())?;
        entry_variables(name, Some(schema)).map_err(|error| error.to_string())?;
    } else {
        secret_variable(name).map_err(|error| error.to_string())?;
    }
    if let Some(defaults) = defaults {
        let Some(schema) = &resolved else {
            return Err("a credential request without a schema names no defaults".to_owned());
        };
        schema
            .check_partial_public(defaults)
            .map_err(|error| error.to_string())?;
    }
    if state
        .vault_requests_for(acting)
        .iter()
        .any(|request| request.name == name)
    {
        return Err(format!(
            "a credential request for \"{name}\" is already pending"
        ));
    }
    if ephemeral_only {
        // A one-off-only request lives only for this Run and never persists to
        // the Vault, so it does not collide with an existing persistent entry.
        return Ok(None);
    }
    // A name the User already holds is not a refusal: the card offers the
    // existing entry to authorize, or a one-off entry beside it, and a replace
    // asks the User to change it. Only a Bot that may already use the entry is
    // asked to say whether the User should replace it. A new name is never
    // refused for capacity here: the User still has to answer the card, and
    // only a persistent save can overflow the Vault.
    match state.vault_entry_named(acting, name) {
        Some(existing) if replace => Ok(Some(existing.entry)),
        Some(existing) if !existing.bots.allows(bot) => Ok(None),
        Some(_) => Err(format!(
            "the Vault already holds an entry named \"{name}\" that you may use; call \
             request_credential again with \"replace\": true if the User should replace it"
        )),
        None => Ok(None),
    }
}

/// The largest summary the record keeps whole.
pub(super) const MAX_SUMMARY_BYTES: usize = 4096;

/// A text a User reads on the approval card.
///
/// Control characters are escaped and the full command is never silently cut:
/// a very long summary says how many bytes it left out. The complete
/// arguments are in the event and in `RunShow`.
pub(super) fn approval_summary(
    call: &LoopCall,
    cwd: Option<&str>,
    style: neha::folder::PathStyle,
) -> String {
    let detail = match call.tool.as_str() {
        neha_loop::tools::RUN_SKILL_SCRIPT => {
            let (skill, script) = script_fields(call);
            match (skill, script) {
                (Some(skill), Some(script)) => Some(format!("{skill} {script}")),
                _ => None,
            }
        }
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START => call
            .arguments
            .get("command")
            .and_then(Value::as_str)
            .map(|command| command.trim().to_owned()),
        neha_loop::tools::READ_FILE
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::LIST_FILES => {
            call.arguments
                .get("path")
                .and_then(Value::as_str)
                .map(|path| {
                    // Show the path the daemon will actually read or write.
                    crate::bot::approval::resolve_action_path_for(path, cwd, style)
                        .or_else(|| crate::bot::approval::action_path_for(path, style))
                        .unwrap_or_else(|| path.trim().to_owned())
                })
        }
        neha_loop::tools::SCREEN_ACT => call
            .arguments
            .get("actions")
            .and_then(Value::as_array)
            .and_then(|actions| {
                let secrets: Vec<String> = actions
                    .iter()
                    .filter(|action| {
                        action.get("kind").and_then(Value::as_str) == Some("type_secret")
                    })
                    .filter_map(|action| {
                        let entry = action.get("entry").and_then(Value::as_str)?;
                        let field = action.get("field").and_then(Value::as_str);
                        Some(match field {
                            Some(field) => format!("type secret \"{entry}\" ({field})"),
                            None => format!("type secret \"{entry}\""),
                        })
                    })
                    .collect();
                (!secrets.is_empty()).then(|| secrets.join(", "))
            }),
        neha_loop::tools::APP_TYPE_SECRET => {
            let entry = call
                .arguments
                .get("entry")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let field = call.arguments.get("field").and_then(Value::as_str);
            let target = call
                .arguments
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let secret = match field {
                Some(field) => format!("type secret \"{entry}\" ({field})"),
                None => format!("type secret \"{entry}\""),
            };
            Some(if target.is_empty() {
                secret
            } else {
                format!("{secret} into {target}")
            })
        }
        _ => None,
    };
    let detail = sanitize_text(detail.as_deref().unwrap_or(""));
    let mut text = if detail.is_empty() {
        format!("{} on this Computer", call.tool)
    } else {
        format!("{}: {detail}", call.tool)
    };
    if let Some(cwd) = cwd {
        text.push_str(&format!(" (in {})", sanitize_text(cwd)));
    }

    clip_summary(&text)
}

/// Whether every Bot a management call names belongs to the acting User.
///
/// Returns whether every Bot one management call names belongs to the user.
///
/// A shared Bot is usable but not owned: its owner answers for it, so Auto
/// review and a routine member write must not judge it. Board claimants and
/// Task assignees are named Bots too.
fn named_bots_owned(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> bool {
    call.named_bots()
        .into_iter()
        .all(|bot| state.owned_bot(bot, acting).is_some())
}

/// Returns whether Auto review may judge one management write.
///
/// Creating a Group with people or as public, or widening a Bot's access,
/// changes who can reach what; those stay with the User even unattended.
fn management_reviewable(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> bool {
    if let neha_loop::tools::SpaceManagementCall::CreateGroup(arguments) = call
        && (!arguments.users.is_empty() || arguments.public)
    {
        return false;
    }
    // A member change on a Bot someone else owns is theirs to answer.
    named_bots_owned(state, acting, call)
}

/// The user-facing summary of one Space management Approval.
///
/// A Grant change names every principal and role the User is about to grant or
/// revoke, so one Allow once can be checked against what it will do. Lists are
/// clipped by [`clip_summary`] rather than shortened silently.
fn space_management_summary(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> String {
    use neha::record::{GroupMemberRef, GroupPrincipal, GroupRole};
    use neha_loop::tools::SpaceManagementCall as Management;

    let user = |id| crate::bot::management::user_name(state, id);
    let bot = |id| crate::bot::management::visible_bot_name(state, acting, id);
    let principal = |principal: GroupPrincipal| {
        crate::bot::management::principal_label(state, acting, principal)
    };
    let role = |role: GroupRole| match role {
        GroupRole::Read => "read",
        GroupRole::Post => "post",
        GroupRole::Manage => "manage",
    };
    let member = |member: GroupMemberRef| match member {
        GroupMemberRef::User { id } => format!("User {:?}", user(id)),
        GroupMemberRef::Bot { id } => format!("Bot {:?}", bot(id)),
    };
    let subscription = |subscription: neha::record::GroupBotSubscription| match subscription {
        neha::record::GroupBotSubscription::Mentions => "mentions",
        neha::record::GroupBotSubscription::NewThreads => "new threads",
    };
    let (named, _) = crate::bot::management::summary_names(state, acting, call);
    let text = match call {
        Management::CreateBot(arguments) => {
            let computer = match arguments.computer {
                Some(neha::surface::BotComputer::Local) => " on the Local Computer",
                Some(neha::surface::BotComputer::Hosted) => " on a new Hosted Computer",
                Some(neha::surface::BotComputer::Id(computer)) => {
                    return clip_summary(&sanitize_text(&format!(
                        "Create Bot {:?} on Computer {computer}",
                        arguments.name
                    )));
                }
                None => " on the Space Computer",
            };
            format!("Create Bot {:?}{computer}", arguments.name)
        }
        Management::UpdateBot(arguments) => {
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(model) = arguments.model {
                changes.push(format!("model {model}"));
            }
            if let Some(thinking) = arguments.thinking {
                changes.push(format!("thinking {thinking:?}").to_lowercase());
            }
            if let Some(instructions) = &arguments.instructions {
                changes.push(format!("instructions {:?}", sanitize_text(instructions)));
            } else if arguments.clear_instructions {
                changes.push("no instructions".to_owned());
            }
            let label = named.unwrap_or_else(|| arguments.bot.to_string());
            if changes.is_empty() {
                format!("Update Bot {label:?}")
            } else {
                format!("Update Bot {label:?}: {}", changes.join(", "))
            }
        }
        Management::DeleteBot { .. } => format!(
            "Delete Bot {:?}",
            named.unwrap_or_else(|| "a Bot".to_owned())
        ),
        Management::CreateGroup(arguments) => {
            let mut members = arguments
                .users
                .iter()
                .map(|id| format!("User {:?}", user(*id)))
                .collect::<Vec<_>>();
            members.extend(
                arguments
                    .bots
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id))),
            );
            let members = if members.is_empty() {
                "no members".to_owned()
            } else {
                members.join(", ")
            };
            let visibility = if arguments.public {
                "public"
            } else {
                "private"
            };
            format!(
                "Create {visibility} Group {:?} for {members}",
                arguments.name
            )
        }
        Management::AddGroupMember(arguments) => format!(
            "Add {} to Group {group:?}",
            member(arguments.member),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::RemoveGroupMember(arguments) => format!(
            "Remove {} from Group {group:?}",
            member(arguments.member),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::SetGroupGrant(arguments) => format!(
            "Set {} to {} in Group {group:?}",
            principal(arguments.principal),
            role(arguments.role),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::RevokeGroupGrant(arguments) => format!(
            "Revoke {} in Group {group:?}",
            principal(arguments.principal),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::SubscribeGroupBot(arguments) => format!(
            "Set Bot {:?} to {} in Group {group:?}",
            bot(arguments.bot),
            subscription(arguments.subscription),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::CreateBoard(arguments) => {
            let mut parts = Vec::new();
            for id in &arguments.users {
                parts.push(format!("User {:?} post", user(*id)));
            }
            for id in &arguments.bots {
                parts.push(format!("Bot {:?} post", bot(*id)));
            }
            if arguments.public {
                parts.push("Everyone read".to_owned());
            }
            if !arguments.claimants.is_empty() {
                let claimants = arguments
                    .claimants
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id)))
                    .collect::<Vec<_>>();
                parts.push(format!("claimants {}", claimants.join(", ")));
            }
            if arguments.canvas.is_some() {
                parts.push("initial Canvas".to_owned());
            }
            if !arguments.tasks.is_empty() {
                parts.push(format!("{} Task(s)", arguments.tasks.len()));
            }
            let shared = !arguments.users.is_empty()
                || !arguments.bots.is_empty()
                || !arguments.claimants.is_empty()
                || arguments.public
                || arguments.tasks.iter().any(|task| task.assignee.is_some());
            let suffix = if parts.is_empty() {
                String::new()
            } else {
                format!(" with {}", parts.join(", "))
            };
            format!(
                "Create {}Board {:?}{suffix}",
                if shared { "shared " } else { "solo " },
                arguments.name
            )
        }
        Management::UpdateBoard(arguments) => {
            let board = named.unwrap_or_else(|| arguments.board.to_string());
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(claimants) = &arguments.claimants {
                let claimants = claimants
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id)))
                    .collect::<Vec<_>>();
                changes.push(if claimants.is_empty() {
                    "no claimants".to_owned()
                } else {
                    format!("claimants {}", claimants.join(", "))
                });
            }
            if let Some(tags) = &arguments.tags {
                changes.push(if tags.is_empty() {
                    "no labels".to_owned()
                } else {
                    format!("labels {}", tags.join(", "))
                });
            }
            for grant in &arguments.grants {
                changes.push(format!(
                    "grant {} {}",
                    principal(grant.principal),
                    role(grant.role)
                ));
            }
            for revoked in &arguments.revoke_grants {
                changes.push(format!("revoke {}", principal(*revoked)));
            }
            match arguments.archived {
                Some(true) => changes.push("archive".to_owned()),
                Some(false) => changes.push("restore".to_owned()),
                None => {}
            }
            if changes.is_empty() {
                format!("Update Board {board:?}")
            } else {
                format!("Update Board {board:?}: {}", changes.join(", "))
            }
        }
        Management::DeleteBoard { board } => {
            format!(
                "Delete Board {:?}",
                named.unwrap_or_else(|| board.to_string())
            )
        }
        Management::RouteToBoard(arguments) => {
            let board = named.unwrap_or_else(|| arguments.board.to_string());
            match (&arguments.canvas, &arguments.task) {
                (Some(canvas), None) => {
                    let mode = match canvas.mode {
                        neha_loop::tools::BoardCanvasMode::Append => "Append to",
                        neha_loop::tools::BoardCanvasMode::Replace => "Replace",
                    };
                    format!("{mode} Canvas on Board {board:?}")
                }
                (None, Some(task)) => format!(
                    "Create Task {:?} on Board {board:?}",
                    sanitize_text(&task.text)
                ),
                _ => format!("Route to Board {board:?}"),
            }
        }
        _ => format!("Manage Space with {}", call.name()),
    };
    clip_summary(&sanitize_text(&text))
}

/// Keeps the head and tail of a very long summary and says what it left out.
pub(super) fn clip_summary(text: &str) -> String {
    if text.len() <= MAX_SUMMARY_BYTES {
        return text.to_owned();
    }
    let mut head_end = 0;
    for (index, ch) in text.char_indices() {
        if index >= 3072 {
            break;
        }
        head_end = index + ch.len_utf8();
    }
    let mut tail_start = text.len();
    for (index, _) in text.char_indices().rev() {
        if text.len() - index > 768 {
            break;
        }
        tail_start = index;
    }
    if tail_start <= head_end {
        return text.to_owned();
    }
    let omitted = tail_start - head_end;

    format!(
        "{}… ({omitted} bytes omitted) …{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// Answers one Subagent catalog call from its SQL Thread anchor and rows.
fn subagent_catalog_answer(runs: &[crate::store::read::SubagentRun], one: Option<Id>) -> String {
    let mut grouped: std::collections::BTreeMap<Id, Vec<&crate::store::read::SubagentRun>> =
        std::collections::BTreeMap::new();
    for run in runs {
        grouped.entry(run.subagent).or_default().push(run);
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    if let Some(id) = one {
        let Some(runs) = grouped.get(&id) else {
            return "No such Subagent belongs to this Conversation.".to_owned();
        };
        let latest = select_subagent_record(runs).expect("a grouped Subagent has at least one Run");
        return json!({
            "subagent": id,
            "title": latest.title,
            "status": latest.status,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": latest.error,
            "steps": latest.steps,
            "plan": latest.plan,
            "runs": runs.len(),
            "output": latest.result,
            // The parent Run becomes tainted only when the child read text it
            // did not write. A record written before the flag existed fails
            // closed to tainted.
            "tainted": latest.tainted != Some(false),
        })
        .to_string();
    }
    let mut items = Vec::new();
    for (id, runs) in grouped.iter().rev().take(20) {
        let latest = select_subagent_record(runs).expect("a grouped Subagent has at least one Run");
        items.push(json!({
            "subagent": id,
            "title": latest.title,
            "status": latest.status,
            "run": latest.id,
            "error": latest.error,
            "runs": runs.len(),
        }));
    }
    json!({"subagents": items}).to_string()
}

/// Answers one Subagent list call from the same snapshot as recovery history.
pub(crate) fn snapshot_subagent_list_answer(
    snapshot: &HistorySnapshot,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    one: Option<Id>,
) -> String {
    let thread = snapshot
        .run(parent_run)
        .and_then(|run| snapshot.message(run.message))
        .and_then(|message| message.thread_id);
    subagent_list_answer_from(
        snapshot.runs.values(),
        thread,
        |message| {
            snapshot
                .message(message)
                .and_then(|message| message.thread_id)
        },
        bot,
        chat,
        acting,
        one,
    )
}

fn select_subagent_record<'a>(
    runs: &[&'a crate::store::read::SubagentRun],
) -> Option<&'a crate::store::read::SubagentRun> {
    crate::state::select_subagent_run(runs.iter().copied(), |run| run.status, |run| run.seq)
}

fn select_subagent_view<'a>(
    runs: &[&'a crate::state::RunView],
) -> Option<&'a crate::state::RunView> {
    crate::state::select_subagent_run(runs.iter().copied(), |run| run.status, |run| run.seq)
}

fn subagent_list_answer_from<'a>(
    runs: impl Iterator<Item = &'a crate::state::RunView>,
    thread: Option<Id>,
    thread_of: impl Fn(Id) -> Option<Id>,
    bot: Id,
    chat: Id,
    acting: Id,
    one: Option<Id>,
) -> String {
    let mut grouped: std::collections::BTreeMap<Id, Vec<&crate::state::RunView>> =
        std::collections::BTreeMap::new();
    for run in runs {
        if run.chat == chat
            && run.bot == bot
            && run.acting == acting
            && thread_of(run.message) == thread
            && let Some(id) = run.subagent
        {
            grouped.entry(id).or_default().push(run);
        }
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    if let Some(id) = one {
        let Some(runs) = grouped.get(&id) else {
            return "No such Subagent belongs to this Conversation.".to_owned();
        };
        let latest = select_subagent_view(runs).expect("a grouped Subagent has at least one Run");
        return json!({
            "subagent": id,
            "title": latest.subagent_title,
            "status": latest.status,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": latest.error,
            "steps": latest.steps.len(),
            "plan": latest.plan.len(),
            "runs": runs.len(),
            "output": latest.result,
            "tainted": latest.tainted != Some(false),
        })
        .to_string();
    }
    let mut items = Vec::new();
    for (id, runs) in grouped.iter().rev().take(20) {
        let latest = select_subagent_view(runs).expect("a grouped Subagent has at least one Run");
        items.push(json!({
            "subagent": id,
            "title": latest.subagent_title,
            "status": latest.status,
            "run": latest.id,
            "error": latest.error,
            "runs": runs.len(),
        }));
    }
    json!({"subagents": items}).to_string()
}

/// Returns the latest Run of one Subagent in the parent's Thread.
pub(crate) fn subagent_latest_run(
    state: &crate::state::State,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    subagent: Id,
) -> Option<crate::state::RunView> {
    let thread = state
        .runs
        .get(&parent_run)
        .and_then(|run| state.run_thread_id(run));
    subagent_latest_run_from(
        state.runs.values(),
        thread,
        |message| {
            state
                .runs
                .values()
                .find(|run| run.message == message && run.chat == chat && run.thread_id.is_some())
                .and_then(|run| run.thread_id)
                .or_else(|| state.message(message, chat).and_then(|view| view.thread_id))
        },
        bot,
        chat,
        acting,
        subagent,
    )
}

/// Returns the latest Run of one Subagent from a recovery history snapshot.
pub(crate) fn snapshot_subagent_latest_run(
    snapshot: &HistorySnapshot,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    subagent: Id,
) -> Option<crate::state::RunView> {
    let thread = snapshot
        .run(parent_run)
        .and_then(|run| snapshot.message(run.message))
        .and_then(|message| message.thread_id);
    subagent_latest_run_from(
        snapshot.runs.values(),
        thread,
        |message| {
            snapshot
                .message(message)
                .and_then(|message| message.thread_id)
        },
        bot,
        chat,
        acting,
        subagent,
    )
}

fn subagent_latest_run_from<'a>(
    runs: impl Iterator<Item = &'a crate::state::RunView>,
    thread: Option<Id>,
    thread_of: impl Fn(Id) -> Option<Id>,
    bot: Id,
    chat: Id,
    acting: Id,
    subagent: Id,
) -> Option<crate::state::RunView> {
    runs.filter(|run| {
        run.subagent == Some(subagent)
            && run.chat == chat
            && run.bot == bot
            && run.acting == acting
            && thread_of(run.message) == thread
    })
    .max_by_key(|run| run.seq)
    .cloned()
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_drain_while_the_bot_gate_is_held_refuses_the_action_start() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use neha::record::{Author, EventDraft, EventKind};

        use super::{PromptParts, RunLog};
        use crate::commands::fixtures::TestSpace;
        use crate::state::AccessView;

        let space = TestSpace::open().await;
        let run = crate::commands::fixtures::run_view(None);
        let (bot, chat, acting, run_id) = (run.bot, run.chat, run.acting, run.id);
        space
            .state
            .write()
            .expect("the Space state")
            .runs
            .insert(run_id, run);
        let log = RunLog {
            plane: space.plane.as_ref(),
            deps: space.deps(),
            bot,
            acting,
            run: run_id,
            chat,
            cwd: None,
            access: AccessView {
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                cwd_writable: false,
                computers: Vec::new(),
            },
            cards: Arc::new(Mutex::new(std::collections::HashMap::new())),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Test Bot".to_owned(),
                bot,
                chat,
                run: run_id,
                acting,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_previews: std::collections::HashMap::new(),
                runtime: space.plane.runtime.clone(),
            },
            history_cursors: Vec::new(),
        };

        // Hold the Bot's gate while the Action start waits for it, begin the
        // drain, then release the gate: the start must be refused under it.
        let gate = space.plane.runs.gate(bot).await;
        let draft = EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            serde_json::json!({"run": run_id}),
        )
        .acting(acting);
        let mut append = Box::pin(log.append_action_started(vec![draft]));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut append)
                .await
                .is_err(),
            "the Action start waits for the Bot gate"
        );

        space.plane.runs.begin_drain();
        drop(gate);

        let error = append
            .await
            .expect_err("a drain while the gate is held refuses the Action start");
        assert!(matches!(error, super::LoopError::Draining), "{error:?}");
        assert!(
            space
                .state
                .read()
                .expect("the Space state")
                .runs
                .get(&run_id)
                .is_some_and(|run| run.actions.is_empty()),
            "no ActionStarted reached the record"
        );
    }

    #[test]
    fn finish_run_builds_one_decodable_terminal_event() {
        use neha::record::Author;
        use neha::record::{EventKind, RunFinished};

        let bot = neha::id::Id::new();
        let acting = neha::id::Id::new();
        let run = neha::id::Id::new();
        let reply = neha::id::Id::new();
        let usage = neha::usage::Usage::default();
        let draft = super::finish_run(
            bot,
            acting,
            run,
            crate::state::RunStatus::Succeeded,
            Some(reply),
            usage,
            None,
            None,
            false,
        );

        assert_eq!(draft.kind, EventKind::RunFinished);
        assert_eq!(draft.author, Author::Bot(bot));
        assert_eq!(draft.acting, Some(acting));
        let decoded: RunFinished = serde_json::from_value(draft.data).unwrap();
        assert_eq!(decoded.run, run);
        assert_eq!(decoded.status, crate::state::RunStatus::Succeeded);
        assert_eq!(decoded.reply, Some(reply));
        assert_eq!(decoded.usage, Some(usage));
        assert_eq!(decoded.error, None);
    }

    use std::time::Duration;

    use neha::record::RunOrigin;
    use neha::time::Timestamp;

    use super::{BudgetExceeded, exceeded_budget};
    use crate::config::LimitsConfig;

    #[test]
    fn a_draining_computer_names_the_reason_its_run_must_stop() {
        use crate::state::{HotControlState, RunStatus, SharedState};

        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            Duration::from_secs(60),
        ))
        .unwrap();
        let computer = neha::id::Id::new();
        let mut run = crate::commands::fixtures::run_view(None);
        run.computer = Some(computer);
        run.status = RunStatus::Running;
        let state = SharedState::from_state(HotControlState::default());
        state.write().unwrap().runs.insert(run.id, run.clone());

        assert_eq!(
            super::draining_refusal(Some(worker.as_ref()), &state, run.id),
            None,
            "a Computer that is not draining admits its Run"
        );
        worker.mark_draining(computer, "Hosted Computers are paused");
        assert_eq!(
            super::draining_refusal(Some(worker.as_ref()), &state, run.id).as_deref(),
            Some("Hosted Computers are paused"),
            "the refusal the Computer entered drains every Run bound to it"
        );
        worker.clear_draining(computer);
        assert_eq!(
            super::draining_refusal(Some(worker.as_ref()), &state, run.id),
            None
        );
    }

    #[test]
    fn an_ordinary_run_stops_at_its_action_limit_not_one_action_earlier() {
        let limits = LimitsConfig::default();
        assert!(
            exceeded_budget(
                RunOrigin::User,
                1_999,
                None,
                None,
                limits,
                Timestamp::UNIX_EPOCH
            )
            .is_none()
        );
        assert_eq!(
            exceeded_budget(
                RunOrigin::User,
                2_000,
                None,
                None,
                limits,
                Timestamp::UNIX_EPOCH
            ),
            Some(BudgetExceeded::Actions {
                used: 2_000,
                limit: 2_000,
            })
        );
        assert_eq!(
            exceeded_budget(
                RunOrigin::User,
                2_001,
                None,
                None,
                limits,
                Timestamp::UNIX_EPOCH
            ),
            Some(BudgetExceeded::Actions {
                used: 2_001,
                limit: 2_000,
            })
        );
    }

    #[test]
    fn standing_work_uses_the_stricter_action_limit() {
        for (run_limit, standing_limit) in [(2, 3), (3, 2)] {
            let limits = LimitsConfig {
                run_max_actions: run_limit,
                standing_work_max_actions: standing_limit,
                ..LimitsConfig::default()
            };
            assert!(
                exceeded_budget(
                    RunOrigin::StandingWork,
                    1,
                    None,
                    None,
                    limits,
                    Timestamp::UNIX_EPOCH
                )
                .is_none()
            );
            assert_eq!(
                exceeded_budget(
                    RunOrigin::StandingWork,
                    2,
                    None,
                    None,
                    limits,
                    Timestamp::UNIX_EPOCH
                ),
                Some(BudgetExceeded::Actions { used: 2, limit: 2 })
            );
        }
    }

    #[test]
    fn a_run_stops_at_the_exact_wall_clock_deadline() {
        let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
        let limit = Duration::from_secs(60);
        let deadline = Timestamp::from_microseconds(
            started.as_microseconds() + i64::try_from(limit.as_micros()).unwrap(),
        )
        .unwrap();
        let before = Timestamp::from_microseconds(deadline.as_microseconds() - 1).unwrap();
        let limits = LimitsConfig {
            run_wall_clock: limit,
            ..LimitsConfig::default()
        };
        assert!(
            exceeded_budget(
                RunOrigin::User,
                0,
                Some(deadline),
                Some(started),
                limits,
                before
            )
            .is_none()
        );
        let exceeded = exceeded_budget(
            RunOrigin::User,
            0,
            Some(deadline),
            Some(started),
            limits,
            deadline,
        )
        .expect("the exact deadline is exhausted");
        assert_eq!(
            exceeded,
            BudgetExceeded::WallClock {
                elapsed: limit,
                limit,
            }
        );
        let message = exceeded.message();
        assert!(message.contains("60s elapsed"), "{message}");
        assert!(message.contains("limit: 60s"), "{message}");
    }

    #[test]
    fn an_old_run_without_a_deadline_uses_its_recorded_start_time() {
        let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
        let limits = LimitsConfig::default();
        let deadline =
            Timestamp::from_microseconds(started.as_microseconds() + 24 * 60 * 60 * 1_000_000)
                .unwrap();
        let before = Timestamp::from_microseconds(deadline.as_microseconds() - 1).unwrap();
        assert!(exceeded_budget(RunOrigin::User, 0, None, Some(started), limits, before).is_none());
        let exceeded =
            exceeded_budget(RunOrigin::User, 0, None, Some(started), limits, deadline).unwrap();
        assert_eq!(
            exceeded,
            BudgetExceeded::WallClock {
                elapsed: Duration::from_secs(24 * 60 * 60),
                limit: Duration::from_secs(24 * 60 * 60),
            }
        );
    }

    #[test]
    fn an_existing_deadline_reports_the_limit_it_was_started_with() {
        let started = Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
        let deadline =
            Timestamp::from_microseconds(started.as_microseconds() + 60 * 60 * 1_000_000).unwrap();
        let limits = LimitsConfig {
            run_wall_clock: Duration::from_secs(24 * 60 * 60),
            ..LimitsConfig::default()
        };
        let exceeded = exceeded_budget(
            RunOrigin::User,
            0,
            Some(deadline),
            Some(started),
            limits,
            deadline,
        )
        .unwrap();
        assert_eq!(
            exceeded,
            BudgetExceeded::WallClock {
                elapsed: Duration::from_secs(60 * 60),
                limit: Duration::from_secs(60 * 60),
            }
        );
    }

    #[test]
    fn a_handoff_target_resolves_by_id_or_exact_name() {
        use neha::id::Id;

        use super::resolve_handoff_target;

        let source = Id::new();
        let writer = Id::new();
        let reviewer = Id::new();
        let members = vec![
            (source, "Scout".to_owned()),
            (writer, "Writer".to_owned()),
            (reviewer, "Reviewer".to_owned()),
        ];

        for target in ["Writer", "writer", "  Writer  ", "@Writer", " @writer "] {
            assert_eq!(
                resolve_handoff_target(&members, source, target).unwrap(),
                writer,
                "{target}"
            );
        }
        assert_eq!(
            resolve_handoff_target(&members, source, &writer.to_string()).unwrap(),
            writer,
            "a Bot id resolves"
        );
        // The source Bot is never a candidate, so its own name resolves to
        // nothing instead of offering a self target.
        let self_named = resolve_handoff_target(&members, source, "@Scout").unwrap_err();
        assert!(
            !self_named.contains(&source.to_string()),
            "the source is not offered as its own target: {self_named}"
        );

        let unknown = resolve_handoff_target(&members, source, "Write").unwrap_err();
        assert!(
            unknown.starts_with("Unknown Group Bot \"Write\"."),
            "{unknown}"
        );
        assert!(unknown.contains("Writer ("), "{unknown}");
        assert!(unknown.contains("Reviewer ("), "{unknown}");
        assert!(
            !unknown.contains("Scout ("),
            "the source is not offered: {unknown}"
        );

        let missing = resolve_handoff_target(&members, source, &Id::new().to_string()).unwrap_err();
        assert!(
            missing.contains("Available Bots in this Group"),
            "{missing}"
        );
    }

    #[test]
    fn a_duplicate_handoff_name_lists_every_candidate() {
        use neha::id::Id;

        use super::resolve_handoff_target;

        let source = Id::new();
        let first = Id::new();
        let second = Id::new();
        let members = vec![
            (source, "Scout".to_owned()),
            (first, "Writer".to_owned()),
            (second, "Writer".to_owned()),
        ];
        let refused = resolve_handoff_target(&members, source, "Writer").unwrap_err();
        assert!(
            refused.starts_with("Ambiguous Group Bot \"Writer\"."),
            "{refused}"
        );
        assert!(refused.contains(&first.to_string()), "{refused}");
        assert!(refused.contains(&second.to_string()), "{refused}");
    }

    #[test]
    fn a_handoff_name_shared_with_the_source_resolves_the_other_bot() {
        use neha::id::Id;

        use super::resolve_handoff_target;

        let source = Id::new();
        let peer = Id::new();
        let members = vec![(source, "Scout".to_owned()), (peer, "Scout".to_owned())];

        assert_eq!(
            resolve_handoff_target(&members, source, "Scout").unwrap(),
            peer,
            "the source is never a target, so its name is not ambiguous"
        );
        let unknown = resolve_handoff_target(&members, source, "Writer").unwrap_err();
        assert!(
            !unknown.contains(&source.to_string()),
            "the source is never offered: {unknown}"
        );
    }
}

#[cfg(test)]
mod trusted_mcp_tests {
    use super::TrustedMcp;
    use neha::id::Id;

    /// The recorded Actions fold in once: a later load must not add Servers the
    /// Run never reached, and the first load must survive.
    #[test]
    fn the_recorded_set_loads_once() {
        let mut trusted = TrustedMcp::default();
        assert!(!trusted.is_loaded());

        let first = Id::new();
        trusted.load(std::iter::once(first).collect());
        assert!(trusted.is_loaded());
        assert!(trusted.is_trusted(first));

        let second = Id::new();
        trusted.load(std::iter::once(second).collect());
        assert!(!trusted.is_trusted(second));
    }

    /// Only a successful answer trusts a Server: a failure must not silence the
    /// next Auto review, and a call without a Server trusts nothing.
    #[test]
    fn only_a_successful_call_trusts_its_server() {
        use neha::record::ActionStatus as RecordedActionStatus;

        let mut trusted = TrustedMcp::default();
        let server = Id::new();

        assert!(!trusted.observe(Some(server), RecordedActionStatus::Failed));
        assert!(!trusted.is_trusted(server));
        assert!(!trusted.observe(None, RecordedActionStatus::Succeeded));
        assert!(trusted.observe(Some(server), RecordedActionStatus::Succeeded));
        assert!(trusted.is_trusted(server));
    }
}

#[cfg(test)]
mod instruction_state_tests {
    use super::InstructionState;

    /// The instruction is frozen once set, and a compaction's replacement is
    /// handed to exactly one next request.
    #[test]
    fn a_replacement_is_delivered_once() {
        let mut state = InstructionState::default();
        assert!(!state.is_set());
        assert_eq!(state.set("first".to_owned()), "first");
        assert_eq!(state.current(), "first");
        assert_eq!(state.take_refreshed(), None);

        assert_eq!(state.replace("second".to_owned()), "second");
        assert_eq!(state.take_refreshed(), Some("second".to_owned()));
        assert_eq!(state.take_refreshed(), None);
    }
}

#[cfg(test)]
mod call_index_tests {
    use super::CallIndex;
    use neha_loop::RecordedCall;

    fn call(id: &str) -> RecordedCall {
        RecordedCall {
            call: id.to_owned(),
            tool: "shell".to_owned(),
            server: None,
            tool_name: None,
            arguments: serde_json::json!({}),
            refused: None,
        }
    }

    /// A call's position is its index among the calls of its step.
    #[test]
    fn a_calls_position_is_its_index_in_its_step() {
        let mut index = CallIndex::default();
        index.remember(1, &[call("a"), call("b")]);
        assert_eq!(index.position(1, &call("b")).unwrap(), 1);
    }

    /// A step the loop never reported and a call outside a recorded step are
    /// distinct errors: an empty fallback must not read as "not in its step".
    #[test]
    fn an_unknown_step_or_call_is_an_error() {
        use super::LoopError;

        let mut index = CallIndex::default();
        let missing_step = index.position(2, &call("a")).unwrap_err();
        assert!(
            matches!(&missing_step, LoopError::Record(message) if message == "the step's calls are not recorded"),
            "{missing_step:?}"
        );

        index.remember(1, &[call("a")]);
        let missing_call = index.position(1, &call("z")).unwrap_err();
        assert!(
            matches!(&missing_call, LoopError::Record(message) if message == "the approved call is not in its step"),
            "{missing_call:?}"
        );
    }
}
