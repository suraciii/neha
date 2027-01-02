//! The record handle one Run writes through.
//!
//! [`RunLog`] carries the command-plane handles and ports a Run shares and
//! owns every append of its events, cards, notes, and compaction.
//!
//! The log borrows the same command authority the server and the Run's pump
//! hold, so every record, Card, and admission check uses one plane.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha::memory::MemoryKind;
use neha::record::{Author, Compacted, Event, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha_loop::model::{Message as LoopMessage, Role as LoopRole};
use neha_loop::{BudgetExceeded, BudgetPressure, LoopError};
use neha_record::locks::LockGuard;
use neha_record::state::RunView;
use neha_record::store::{
    AppendRequest, ContinuationWrite, ReasoningRow, ReasoningWrite, RunMetadataWrite,
    VaultValueWrite,
};
use serde_json::Value;

use crate::expiry::Expiry;
use crate::memory::{MemoryWrite, memory_entries_for_call, plan_remember_with_entries};
use crate::ports::{BotBlobPort, BotHost, BotLinksPort, PlaneHolder};
use crate::run::RunQueue;
use crate::run::prompt::HistoryCursor;

use super::PromptParts;
use super::compaction::{Compactor, FlushedNote};
use super::guards::{draining_refusal, exceeded_budget, resolve_subagent_automation_derived};

/// Plans one silent-flush note, returning the approvals lock guard that must
/// stay held while the caller appends the draft, or `Ok(None)` when the plan
/// superseded or refused it.
///
/// `Err(())` means a read or serialization failed; the caller stops writing
/// the rest of the flush, as a failed note write does. Activity is not part of
/// the plan, so a live Run's compaction and a completed Run's background
/// pre-compaction share it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn plan_flushed_note<'a>(
    locks: &'a neha_record::locks::Locks,
    store: &neha_record::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    chat: Id,
    run: Id,
    note: &FlushedNote,
) -> Result<Option<(LockGuard<'a>, EventDraft)>, ()> {
    let write = locks.approvals().await;
    let reader = store.reader();
    let entries = memory_entries_for_call(&reader, bot, &note.replaces)
        .await
        .map_err(|_| ())?;
    let planned = {
        let state = state.read().map_err(|_| ())?;
        let Some(owner) = state.bots.get(&bot).map(|bot| bot.owner) else {
            return Err(());
        };
        plan_remember_with_entries(
            &state,
            &entries,
            bot,
            owner,
            acting,
            chat,
            run,
            MemoryKind::Note,
            None,
            &note.text,
            &note.replaces,
        )
    };
    let MemoryWrite::Add { entry, .. } = planned else {
        return Ok(None);
    };
    let data = serde_json::to_value(&entry).map_err(|_| ())?;
    Ok(Some((
        write,
        EventDraft::new(EventKind::MemoryAdded, Author::Bot(bot), data).acting(acting),
    )))
}

/// Where one run records what it does.
///
/// The log borrows the same command authority the server and the Run's pump
/// hold, so every record, Card, and admission check uses one plane. The pump's
/// narrow handles travel with it for the Model call and the worker wake.
#[derive(Clone)]
pub struct RunLog<'a> {
    /// The domain handles and ports every Run and Bot tool shares.
    pub plane: &'a PlaneHolder,
    /// The queue and its Model handles, so a record operation can wake a lane.
    pub deps: &'a crate::run::RunDeps,
    pub bot: Id,
    pub acting: Id,
    pub run: Id,
    /// The Chat the run works in.
    pub chat: Id,
    pub cwd: Option<String>,
    /// The access this run's actions carry, pinned when it started.
    pub access: neha_record::state::AccessView,
    /// The events of each Card a tool made, waiting for the action's result.
    ///
    /// A Card's File and Message are recorded in the same append as the
    /// action's result: an append that fails leaves no Card and no orphan.
    pub cards: std::sync::Arc<Mutex<HashMap<Id, Vec<EventDraft>>>>,
    /// The command-plane locks staged with each Card, by the action that staged
    /// them. A tool that stages a Card under a lock (such as the library lock
    /// `skill_save` takes) leaves the guard here; the recorder takes both and
    /// releases the lock only after the Card's append commits.
    pub card_locks: std::sync::Arc<Mutex<HashMap<Id, Vec<LockGuard<'a>>>>>,
    /// Whether this run already attempted a compaction. A run attempts one
    /// summary at most: a flush that wrote notes is not run again when the
    /// summary that followed it failed.
    pub attempted: std::sync::Arc<AtomicBool>,
    /// The pieces of the prompt a silent note turn can change.
    pub parts: PromptParts,
    /// The Chat-history entries the request prompt holds, captured from the
    /// same snapshot that built it. A mid-run compaction summarizes a prefix
    /// of this list, so its boundary is the entry's record cursor rather than
    /// a cursor re-derived from the projection.
    pub history_cursors: Vec<HistoryCursor>,
}

impl<'a> RunLog<'a> {
    /// The record this run appends through.
    pub fn store(&self) -> &'a neha_record::store::ProjectedStore {
        &self.plane.store
    }

    /// The in-process projection.
    pub fn state(&self) -> neha_record::state::StateRef<'a> {
        &self.plane.state
    }

    /// The live event stream a record append broadcasts on.
    pub fn events(&self) -> &'a tokio::sync::broadcast::Sender<Arc<Event>> {
        &self.plane.events
    }

    /// The queue whose per-Bot gate serializes this run's appends with a stop,
    /// a start, and the run's own end.
    pub fn runs(&self) -> &'a RunQueue {
        &self.plane.runs
    }

    /// The live Computer channels used by Automation admission.
    pub fn links(&self) -> &'a dyn BotLinksPort {
        self.plane.links.as_ref()
    }

    /// The delivery, metrics, and membership host.
    pub fn host(&self) -> &'a dyn BotHost {
        self.plane.host.as_ref()
    }

    /// Admits one Bot-originated write through the host's write gate.
    pub async fn admit_write(&self, check_member: bool) -> Result<(), crate::error::BotError> {
        self.host().admit_write(self.acting, check_member).await
    }

    /// Where a picture an action made is stored for the record to name.
    pub fn blobs(&self) -> &'a dyn BotBlobPort {
        self.plane.blobs.as_ref()
    }

    /// The command-plane locks a Run's writes share with commands, in the
    /// global order. A memory write's plan and its append take the approvals
    /// lock: two calls that plan against the same projection must not both
    /// write, or the record holds an event the projection refuses on replay.
    pub fn locks(&self) -> &'a neha_record::locks::Locks {
        &self.plane.locks
    }

    /// The clock and limit used when this run asks an unattended request.
    pub fn expiry(&self) -> &'a Expiry {
        &self.plane.expiry
    }

    /// Automation limits and serialized firing decisions.
    pub fn automation(&self) -> &'a crate::automation::AutomationControl {
        &self.plane.automation
    }

    /// Returns whether the owning Space has begun a fatal or normal close.
    pub fn is_closed(&self) -> bool {
        self.plane.is_closed()
    }

    /// Returns whether the owning Pod began handing this Space to another owner.
    ///
    /// A drain is not a close: the Run stops at its next safe point and keeps
    /// its place in the record instead of failing or being cancelled.
    pub fn pod_draining(&self) -> bool {
        self.plane.runs.draining()
    }

    /// Returns the budget that stops this Run before its next Provider attempt
    /// or Action dispatch.
    pub async fn budget_exceeded(&self) -> Option<BudgetExceeded> {
        let automation_derived =
            resolve_subagent_automation_derived(self.store(), self.state(), self.run).await;
        self.budget_exceeded_with(automation_derived)
    }

    /// Returns the budget that stops this Run using a pre-resolved
    /// `automation_derived` flag (for synchronous attempt-boundary closures).
    pub fn budget_exceeded_with(&self, automation_derived: bool) -> Option<BudgetExceeded> {
        let state = self.state().read().ok()?;
        let run = state.runs.get(&self.run)?;
        exceeded_budget(
            run.origin,
            automation_derived,
            run.actions.len(),
            run.budget_deadline,
            run.started_at,
            self.automation().limits,
            self.expiry().clock().now(),
        )
    }

    /// Returns whether this Run is approaching its Action or wall-clock budget
    /// ceiling so the loop can wrap up cleanly before the hard limit trips.
    pub async fn budget_pressure(&self) -> BudgetPressure {
        let automation_derived =
            resolve_subagent_automation_derived(self.store(), self.state(), self.run).await;
        let Ok(state) = self.state().read() else {
            return BudgetPressure::Normal;
        };
        let Some(run) = state.runs.get(&self.run) else {
            return BudgetPressure::Normal;
        };
        super::guards::budget_pressure(
            run.origin,
            automation_derived,
            run.actions.len(),
            run.budget_deadline,
            run.started_at,
            self.automation().limits,
            self.expiry().clock().now(),
        )
    }

    /// Why this Run's Computer stopped admitting a new step or Action.
    pub fn draining_refusal(&self) -> Option<String> {
        draining_refusal(
            |computer| self.plane.quota.draining_reason(computer),
            self.state(),
            self.run,
        )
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
    pub(super) fn decision(&self) -> Option<u64> {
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
    async fn thread_claim(&self) -> Result<Option<neha_record::state::TaskChain>, LoopError> {
        self.claim_of_thread(self.run).await
    }

    /// The claim of the Board Task in `run`'s Thread, as the record holds it.
    async fn claim_of_thread(
        &self,
        run: Id,
    ) -> Result<Option<neha_record::state::TaskChain>, LoopError> {
        let coords = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state
                .runs
                .get(&run)
                .map(|run| (run.chat, state.run_thread(run)))
        };
        let Some((chat, thread)) = coords else {
            return Ok(None);
        };
        let task = self
            .plane
            .store
            .reader()
            .task_for_thread(chat, thread)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        match task {
            Some(task) => neha_record::state::task_chain::resolve(
                &self.plane.store.reader(),
                self.state(),
                &task,
            )
            .await
            .map(Some)
            .map_err(|error| LoopError::Record(error.to_string())),
            None => Ok(None),
        }
    }

    /// Returns the deadline this run's next unattended request carries.
    pub(super) async fn expires_at(&self) -> Result<Option<neha::time::Timestamp>, LoopError> {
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

        Ok(self.expiry().expires_at_with_task(
            &state,
            run,
            chain.as_ref(),
            chain.as_ref().map(|chain| &chain.task),
        ))
    }

    /// Whether the run owes a fresh screenshot after the action being
    /// recorded.
    ///
    /// Dispatch sets the requirement when it refuses a stale screen input, and
    /// the record carries it so a restart refuses every later input the same.
    pub(super) fn observation_required(&self) -> bool {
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
    pub(super) async fn append_subagent(
        &self,
        parent: Id,
        lane: Option<Id>,
        drafts: Vec<EventDraft>,
    ) -> Result<bool, LoopError> {
        let command = Id::new();
        let request = AppendRequest::new(command, format!("run.record:{command}"), drafts);
        let _gate = self.runs().gate(self.bot).await;
        let (run, thread) = {
            let state = self
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&parent).cloned() else {
                return Ok(false);
            };
            let thread = state.run_thread(&run);
            (run, thread)
        };
        let task = self
            .plane
            .store
            .reader()
            .task_for_thread(run.chat, thread)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let chain = match &task {
            Some(task) => Some(
                neha_record::state::task_chain::resolve(
                    &self.plane.store.reader(),
                    self.state(),
                    task,
                )
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?,
            ),
            None => None,
        };
        if !neha_record::state::task_chain::may_derive(&run, task.as_ref(), chain.as_ref()) {
            return Ok(false);
        }
        // The claim was resolved from the record, so a walk that did not reach
        // its start is a missing row rather than a lane this Run may open.
        if task
            .as_ref()
            .is_some_and(neha_record::state::task_chain::is_bound_task)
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
    pub(super) async fn may_stop_lanes(&self, targets: &[Id]) -> Result<bool, LoopError> {
        let locked = || LoopError::Record("the Space state is locked".to_owned());
        let (caller, thread) = {
            let state = self.state().read().map_err(|_| locked())?;
            let Some(caller) = state.runs.get(&self.run).cloned() else {
                return Ok(false);
            };
            let thread = state.run_thread(&caller);
            (caller, thread)
        };
        let Some(task) = self
            .plane
            .store
            .reader()
            .task_for_thread(caller.chat, thread)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
        else {
            return Ok(true);
        };
        let chain = Some(
            neha_record::state::task_chain::resolve(
                &self.plane.store.reader(),
                self.state(),
                &task,
            )
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?,
        );
        if !neha_record::state::task_chain::may_derive(&caller, Some(&task), chain.as_ref()) {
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
            if !neha_record::state::task_chain::may_touch_lane(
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
    pub(super) async fn run_view(&self, run: Id) -> Result<Option<RunView>, LoopError> {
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
        task: Option<&neha_record::state::TaskView>,
        chain: Option<&neha_record::state::TaskChain>,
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
            .reader()
            .subagent_runs(neha_record::store::read::SubagentQuery {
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
        Ok(neha_record::state::task_chain::may_touch_lane(
            run,
            &latest,
            parent.as_ref(),
            task,
            chain,
        ))
    }

    /// Appends one run command with the Bot's gate already held and returns
    /// the committed events.
    async fn record_locked_events(&self, request: AppendRequest) -> Result<Vec<Event>, LoopError> {
        if !self.is_active()? {
            return Err(LoopError::Cancelled);
        }
        let outcome = self
            .plane
            .store
            .append(request)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        Ok(outcome.events)
    }

    /// Appends one run command with the Bot's gate already held.
    pub(super) async fn record_locked(&self, request: AppendRequest) -> Result<(), LoopError> {
        self.record_locked_events(request).await?;
        Ok(())
    }

    /// Appends the events of the run and streams them to subscribers.
    pub async fn append(&self, drafts: Vec<EventDraft>) -> Result<(), LoopError> {
        self.record_with_vault(drafts, Vec::new()).await
    }

    /// Appends one Action's start under the Bot's gate.
    ///
    /// The drain check runs after the gate is held: a drain that begins while
    /// the append waits for the gate must not record an Action that the Pod
    /// will not run. Returning [`LoopError::Draining`] leaves the Run Running
    /// for its new owner, which replays this call.
    pub async fn append_action_started(&self, drafts: Vec<EventDraft>) -> Result<(), LoopError> {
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
    pub async fn append_at(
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

    /// Appends events and Vault value changes in the same transaction.
    pub(super) async fn record_with_vault(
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
    pub(super) async fn append_reply(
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
    pub fn bot_draft(&self, kind: EventKind, data: Value) -> EventDraft {
        let draft = EventDraft::new(kind, Author::Bot(self.bot), data).acting(self.acting);
        if matches!(
            kind,
            EventKind::ApprovalRequested | EventKind::ApprovalDecided
        ) && draft
            .data
            .as_object()
            .and_then(|object| object.get("outgoing_draft"))
            .is_some_and(|draft| !draft.is_null())
        {
            draft.at_version(2)
        } else {
            draft
        }
    }

    /// Keeps the events of a Card until the action that made it finishes.
    pub fn stage_card(&self, action: Id, drafts: Vec<EventDraft>) {
        if let Ok(mut cards) = self.cards.lock() {
            cards.insert(action, drafts);
        }
    }

    /// Keeps the events of a Card and one command-plane lock until the action
    /// that made it finishes.
    ///
    /// The recorder takes both and holds the lock until the append that
    /// records the Card and the action's result commits. A Card staged under a
    /// lock therefore never waits in memory while another command can act on
    /// the state the tool read.
    pub fn stage_card_with_lock(&self, action: Id, drafts: Vec<EventDraft>, lock: LockGuard<'a>) {
        match self.card_locks.lock() {
            Ok(mut locks) => {
                locks.entry(action).or_default().push(lock);
            }
            Err(poisoned) => {
                poisoned.into_inner().entry(action).or_default().push(lock);
            }
        }
        self.stage_card(action, drafts);
    }

    /// Takes the events of the Card one action made.
    pub(super) fn take_card(&self, action: Id) -> Vec<EventDraft> {
        self.cards
            .lock()
            .ok()
            .and_then(|mut cards| cards.remove(&action))
            .unwrap_or_default()
    }

    /// Takes the staged Card drafts of one action, for tests outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    pub fn take_card_for_test(&self, action: Id) -> Vec<EventDraft> {
        self.take_card(action)
    }

    /// Takes the command-plane locks the Card one action staged holds.
    pub fn take_card_locks(&self, action: Id) -> Vec<LockGuard<'a>> {
        self.card_locks
            .lock()
            .ok()
            .and_then(|mut locks| locks.remove(&action))
            .unwrap_or_default()
    }

    /// Reads recent memory texts explicitly deleted by a User in this Run's
    /// writable memory scope so silent compaction flushes do not resurrect them.
    pub async fn removed_memory_tombstones(&self) -> Vec<String> {
        let scope_info = {
            let Ok(state) = self.state().read() else {
                return Vec::new();
            };
            let Some(owner) = state.bots.get(&self.bot).map(|bot| bot.owner) else {
                return Vec::new();
            };
            crate::memory::conversation_scope(&state, self.acting, self.chat, owner)
        };
        self.store()
            .reader()
            .user_removed_memories(self.bot, scope_info.0, scope_info.1, self.acting, 20)
            .await
            .unwrap_or_default()
    }

    /// Writes the notes a compaction's silent turn found.
    ///
    /// A note is the Bot's own record entry, written for the User it acts for:
    /// it posts nothing in the Conversation and asks no approval. A capacity
    /// refusal changes no entry, and a turn that failed to write one note
    /// skips the rest instead of blocking the compaction.
    pub async fn write_notes(
        &self,
        compactor: &Compactor<'_>,
        conversation: &[LoopMessage],
        tools: &[neha_loop::model::ToolSpec],
        mcp_catalog: &str,
        static_system_bytes: Option<usize>,
    ) {
        let (messages, rebuilt_static_bytes) = self
            .flushed_conversation_with_static_bytes(conversation, mcp_catalog)
            .await;
        let tombstones = self.removed_memory_tombstones().await;
        self.write_flushed_notes_with_tombstones(
            compactor
                .flush_with_tombstones(
                    &messages,
                    tools,
                    &tombstones,
                    rebuilt_static_bytes.or(static_system_bytes),
                )
                .await,
            &tombstones,
        )
        .await;
    }

    /// Writes the notes one silent turn found, in the scope the conversation
    /// decides, and merges the notes each one replaces.
    pub async fn write_flushed_notes(&self, notes: Vec<FlushedNote>) {
        let tombstones = self.removed_memory_tombstones().await;
        self.write_flushed_notes_with_tombstones(notes, &tombstones)
            .await;
    }

    /// Writes silent-flush notes while deterministically skipping any entry
    /// whose normalized text matches a User-deleted tombstone in this scope.
    pub async fn write_flushed_notes_with_tombstones(
        &self,
        notes: Vec<FlushedNote>,
        tombstones: &[String],
    ) {
        if self.admit_write(true).await.is_err() {
            // An inactive member must not get silent compaction notes; the
            // compaction itself may still finish.
            return;
        }
        let blocked: std::collections::HashSet<String> = tombstones
            .iter()
            .map(|text| neha::memory::normalize_memory_match_key(text))
            .filter(|text| !text.is_empty())
            .collect();
        for note in notes {
            if !blocked.is_empty()
                && blocked.contains(&neha::memory::normalize_memory_match_key(&note.text))
            {
                continue;
            }
            let planned = match plan_flushed_note(
                self.locks(),
                self.store(),
                self.state(),
                self.bot,
                self.acting,
                self.chat,
                self.run,
                &note,
            )
            .await
            {
                Err(()) => return,
                Ok(None) => continue,
                Ok(Some(planned)) => planned,
            };
            let (_write, draft) = planned;
            // The approvals lock stays held across the Bot gate, the same order
            // a foreground memory write takes.
            if let Err(error) = self.append(vec![draft]).await {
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
    pub async fn flushed_conversation(
        &self,
        conversation: &[LoopMessage],
        mcp_catalog: &str,
    ) -> Vec<LoopMessage> {
        self.flushed_conversation_with_static_bytes(conversation, mcp_catalog)
            .await
            .0
    }

    /// Returns the conversation a silent note turn reads together with the
    /// static-prefix boundary of a system prompt this call rebuilt.
    ///
    /// A caller that already passed a system Message keeps its own boundary
    /// and receives `None` here.
    pub async fn flushed_conversation_with_static_bytes(
        &self,
        conversation: &[LoopMessage],
        mcp_catalog: &str,
    ) -> (Vec<LoopMessage>, Option<usize>) {
        let mut messages = conversation.to_vec();
        let mut static_system_bytes = None;
        if !messages
            .first()
            .is_some_and(|message| message.role == LoopRole::System)
        {
            let bot_memories = self
                .store()
                .reader()
                .bot_memories(self.parts.bot, true)
                .await
                .unwrap_or_default();
            let built =
                crate::run::prompt::prompt_parts_for_with_previews_and_memories_and_capabilities(
                    self.state(),
                    &self.parts.bot_name,
                    self.parts.bot,
                    self.parts.chat,
                    self.parts.run,
                    self.parts.acting,
                    &self.parts.skills,
                    mcp_catalog,
                    &self.parts.unavailable_mcps,
                    Some(self.links()),
                    &bot_memories,
                    self.parts.capabilities,
                );
            static_system_bytes = built.static_bytes;
            messages.insert(0, LoopMessage::system(built.text));
        }
        (messages, static_system_bytes)
    }

    /// Records the summary that replaces a span of the Chat's Messages and
    /// returns the committed `ChatCompacted` event's `Seq`.
    pub async fn record_compaction(
        &self,
        thread: Option<Id>,
        up_to_seq: Seq,
        summary: String,
    ) -> Result<Option<Seq>, LoopError> {
        let data = serde_json::to_value(Compacted {
            chat: self.chat,
            thread,
            bot: self.bot,
            up_to_seq,
            summary: neha::computer::sanitize_nul(summary),
        })
        .map_err(|error| LoopError::Record(error.to_string()))?;
        let command = Id::new();
        let request = AppendRequest::new(
            command,
            format!("run.record:{command}"),
            vec![self.bot_draft(EventKind::ChatCompacted, data)],
        );
        let _gate = self.runs().gate(self.bot).await;
        let events = self.record_locked_events(request).await?;
        Ok(events.last().map(|event| event.seq))
    }
}
