//! The Run recorder that records steps, actions, and tool answers.
//!
//! [`RunRecorder`] implements the Model loop's [`Recorder`] contract over
//! one [`RunLog`], and holds the state one Run accumulates across steps.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use neha::computer::{ActionStatus, Picture, ToolOutput};
use neha::id::Id;
use neha::record::{
    ActionStatus as RecordedActionStatus, ApprovalReason, ApprovalScope, Author, CardData,
    EventDraft, EventKind, QUESTION_CARD_KIND, QuestionRequested, RunPlanned,
};
use neha::surface::ThinkingLevel;
use neha_loop::model::{Message as LoopMessage, ReasoningCapture, Role as LoopRole};
use neha_loop::tools::{LoadToolsCall, MemoryCall, PlanCall, SubagentCall};
use neha_loop::{
    BudgetExceeded, LoadedTools, LoopError, QuestionAnswer, RecordedCall as LoopCall, Recorder,
    VaultAnswer,
};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::{RunView, State};
use neha_record::store::ReasoningRow;
use neha_record::store::read::{BotReplyQuery, PendingDeliveryQuery};
use serde_json::{Value, json};

use crate::approval::cautions_for_call;
use crate::memory::{MemoryWrite, plan_memory_with_entries};
use crate::ports::BotToolFailureStatus;
use crate::run::auto_review::ApprovalGate;
use crate::run::redaction::{Scrubbed, sanitize_summary};

use super::RunLog;
use super::answers::{approval_summary, created_bot_from_output};
use super::approval::{self, ApprovalPlan};
use super::call_approval::{
    add_approval_skips, allow_for_approval, approve_computer_mcp, approve_mcp,
};
use super::compaction::{Compactor, mid_run_cut, summary_message};
use super::mcp::{ToolCatalog, mcp_call_identity_matches};
use super::state::{ActionIdentity, CallIndex, InstructionState, TrustedMcp};

#[cfg(feature = "test-support")]
use super::{memory_pause, subagent_pause};

/// Records the steps and actions of one run.
pub struct RunRecorder<'a> {
    pub log: RunLog<'a>,
    /// The resolved Model name captured with every reply.
    pub model_name: String,
    /// The thinking level captured with every reply.
    pub thinking_level: Option<ThinkingLevel>,
    /// The Vault-aware scrubber used before reasoning reaches the Store.
    pub reasoning_redactor: Option<&'a dyn ReasoningRedactor>,
    /// The calls of each step the loop asked about.
    pub call_index: CallIndex,
    /// The tools this run offers on demand: MCP groups and the built-in group.
    pub mcp: ToolCatalog,
    /// What each started action records, by its identifier.
    pub identities: HashMap<Id, ActionIdentity>,
    /// The Bots this Run created through its successful `space_create_bot`
    /// calls.
    ///
    /// A resumed Run rebuilds the set from the recorded Actions, so a restart
    /// cannot launder a Bot this Run did not create or forget one it did.
    pub created_bots: HashSet<Id>,
    /// The sentence a started takeover request will record.
    pub pending_takeover: Option<String>,
    /// Whether the run's takeover wait was recorded with its request.
    pub recorded_takeover_wait: bool,
    /// The Model calls a compaction makes, on the run's own Provider.
    pub compactor: Compactor<'a>,
    /// The MCP Servers this Run already reached through a successful call.
    pub trusted_mcp: TrustedMcp,
    /// The meter for this Run's Model calls, when billing is available. Auto
    /// review prices its own Model through it.
    pub meter: Option<std::sync::Arc<neha_record::billing::RunUsageMeter>>,
    /// Whether the Run already read text it did not write (the aggregate
    /// level).
    ///
    /// It covers a shell, file, process, skill script, screen or app snapshot,
    /// or Home Computer MCP answer, an MCP server's tool answer, a successful
    /// `space_read_context` Library Page read, or a tainted Subagent delivery
    /// or detail read. Space-internal Messages, Group history, Canvas, and a
    /// Task Thread read are a trusted circle and never set it. A resumed Run
    /// rebuilds this flag from its recorded Actions, deliveries, and detail
    /// reads, so a restart cannot launder a tainted Run. Silent compaction
    /// Note flush and durable Space writes respect it; Auto review and the
    /// Standard Automation and routine Space management gates read
    /// [`Self::external_taint`].
    pub tainted: bool,
    /// Whether the Run already read content from outside the Space's own
    /// machines: a Space MCP answer, an open-web read, a Library Page, an
    /// `externalRead` script, an SSH Computer, a Watcher or ProcessEvent
    /// input, or a Subagent that read one. Own Hosted or Local Computers never
    /// make each other external. This level guides Auto review and the
    /// Standard Automation and routine Space management gates; it is
    /// persisted on `RunFinished.external_taint`.
    pub external_taint: bool,
    /// The system Message this Run sends, and whether a compaction asked the
    /// next request to carry a rebuilt one.
    pub instruction: InstructionState,
}

/// The object-safe asynchronous scrubber one Run applies to Provider reasoning.
pub trait ReasoningRedactor: Send + Sync {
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

    /// Returns the cleaned display summary, or `None` when it must be
    /// dropped.
    ///
    /// `None` means the text matched a secret the Run must not record, or
    /// nothing displayable remained, so the caller falls back to its
    /// deterministic rule summary.
    fn scrub_summary<'a>(
        &'a self,
        text: &'a str,
        limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>;
}

/// Sanitizes one free-text display field for the event copy of a call.
///
/// Only a built-in call's `summary` (on the tools that accept it) and
/// `process_start.label` are touched. An MCP server owns its arguments, so
/// they are returned unchanged. A value that cannot be kept is dropped from
/// the copy so readers fall back to the deterministic rule summary; the
/// loop's own call arguments keep their original semantics.
pub(super) async fn record_arguments<'a>(
    redactor: Option<&dyn ReasoningRedactor>,
    server: Option<Id>,
    tool: &str,
    arguments: &'a Value,
) -> std::borrow::Cow<'a, Value> {
    if server.is_some() {
        return std::borrow::Cow::Borrowed(arguments);
    }
    let summary = neha_loop::tools::takes_summary(tool);
    let label = tool == neha_loop::tools::PROCESS_START;
    if !summary && !label {
        return std::borrow::Cow::Borrowed(arguments);
    }
    let Value::Object(entries) = arguments else {
        return std::borrow::Cow::Borrowed(arguments);
    };
    let mut cleaned = Vec::new();
    if summary && let Some(text) = entries.get("summary").and_then(Value::as_str) {
        cleaned.push((
            "summary",
            scrub_display_text(redactor, text, neha_loop::tools::MAX_SUMMARY_CHARS).await,
        ));
    }
    if label && let Some(text) = entries.get("label").and_then(Value::as_str) {
        cleaned.push((
            "label",
            scrub_display_text(redactor, text, neha_loop::tools::MAX_PROCESS_LABEL_CHARS).await,
        ));
    }
    if cleaned.is_empty() {
        return std::borrow::Cow::Borrowed(arguments);
    }
    let mut entries = entries.clone();
    for (key, value) in cleaned {
        match value {
            Some(value) => {
                entries.insert(key.to_owned(), Value::String(value));
            }
            None => {
                entries.remove(key);
            }
        }
    }
    std::borrow::Cow::Owned(Value::Object(entries))
}

/// Cleans one display string through the Run's Vault redactor, if any.
async fn scrub_display_text(
    redactor: Option<&dyn ReasoningRedactor>,
    text: &str,
    limit: usize,
) -> Option<String> {
    match redactor {
        Some(redactor) => redactor.scrub_summary(text, limit).await,
        None => sanitize_summary(text, &Scrubbed::empty(), limit),
    }
}

impl RunRecorder<'_> {
    /// Rebuilds the instruction from the record as it stands now.
    ///
    /// The MCP catalog is fixed for the Run and sits among the static tool
    /// instructions, so a rebuilt prompt keeps the same prefix ordering as the
    /// one it replaces.
    async fn fresh_instruction(&self) -> String {
        let catalog = self.mcp.prompt_catalog();
        let bot_memories = self
            .log
            .store()
            .reader()
            .bot_memories(self.log.parts.bot, true)
            .await
            .unwrap_or_default();
        crate::run::prompt::prompt_for_with_previews_and_memories(
            self.log.state(),
            &self.log.parts.bot_name,
            self.log.parts.bot,
            self.log.parts.chat,
            self.log.parts.run,
            self.log.parts.acting,
            &self.log.parts.skills,
            &catalog,
            &self.log.parts.unavailable_mcps,
            Some(self.log.links()),
            &bot_memories,
        )
    }

    /// The system Message this Run sends, built once from the record.
    ///
    /// A later step keeps the same bytes even when the Bot writes a plan or a
    /// memory: those results are in the history the Model already read, and a
    /// frozen prefix is what keeps the Provider's cache warm.
    pub async fn start_instruction(&mut self) -> String {
        if self.instruction.is_set() {
            return self.instruction.current();
        }
        let fresh = self.fresh_instruction().await;
        self.instruction.set(fresh)
    }

    /// Rebuilds the frozen instruction after a compaction replaced history.
    pub async fn refresh_instruction(&mut self) -> String {
        let refreshed = self.fresh_instruction().await;
        self.instruction.replace(refreshed)
    }

    /// Rebuilds the Servers this Run already reached, once, before the first
    /// read or write of the set. The set is intentionally not loaded during
    /// Run start: the Run may not be projected yet.
    pub(super) fn ensure_trusted_mcp_servers(&mut self) {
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
                    .map(crate::run::auto_review::trusted_mcp_servers)
            })
            .unwrap_or_default();
        self.trusted_mcp.load(recorded);
    }

    /// The pending Steers and every File row their Messages carry.
    async fn steer_inputs(
        &self,
    ) -> Result<Vec<(neha_loop::Steer, Vec<neha_record::state::FileView>)>, LoopError> {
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
                    text.push_str(&neha_record::state::app_context_prompt(entries));
                } else if let Some(hot) = state.message(view.id, view.chat)
                    && hot.seq == view.seq
                {
                    text.push_str(&neha_record::state::app_context_prompt(&hot.app_context));
                }
                text
            } else if let Some(hot) = state.message(message, run_chat) {
                state.model_text(hot)
            } else {
                continue;
            };
            let files = match projected.messages.get(&message) {
                Some(view) => projected.file_views(view).into_iter().cloned().collect(),
                None => state
                    .message(message, run_chat)
                    .map(|view| {
                        view.file_ids()
                            .into_iter()
                            .filter_map(|file| state.files.get_keyed(&(file, run_chat)).cloned())
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            steers.push((
                neha_loop::Steer {
                    message,
                    text,
                    pictures: Vec::new(),
                },
                files,
            ));
        }
        Ok(steers)
    }

    /// Returns the call's position among the calls of its step.
    ///
    /// The loop keeps each step's call identifiers distinct, so the position
    /// is exact; the record uses it to resume at the same call.
    pub fn call_index(&self, step: u32, call: &LoopCall) -> Result<u32, LoopError> {
        self.call_index.position(step, call)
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
        Ok(self
            .steer_inputs()
            .await?
            .into_iter()
            .map(|(steer, _)| steer)
            .collect())
    }

    async fn steers_for_request(
        &mut self,
        messages: &[LoopMessage],
        reads_images: bool,
    ) -> Result<Vec<neha_loop::Steer>, LoopError> {
        let inputs = self.steer_inputs().await?;
        let subagent = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?
            .runs
            .get(&self.log.run)
            .and_then(|run| run.subagent);
        if subagent.is_some() {
            return Ok(inputs.into_iter().map(|(steer, _)| steer).collect());
        }
        let mut budget = crate::run::prompt::TurnPictureBudget::from_history(messages);
        let mut noted = messages.iter().any(|entry| {
            entry.role == LoopRole::User
                && entry
                    .content
                    .as_deref()
                    .is_some_and(|text| text.contains(neha::model::NON_VISION_PICTURE_NOTE))
        });
        let mut steers = Vec::with_capacity(inputs.len());
        for (mut steer, files) in inputs {
            if !reads_images {
                if !noted
                    && files
                        .iter()
                        .any(|file| crate::run::prompt::is_vision_image(&file.media_type))
                {
                    if !steer.text.is_empty() {
                        steer.text.push('\n');
                    }
                    steer.text.push_str(neha::model::NON_VISION_PICTURE_NOTE);
                    noted = true;
                }
            } else {
                steer.pictures = budget.load_files(&files, self.log.blobs()).await;
            }
            steers.push(steer);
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
        let (chat, thread) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            (run.chat, state.run_thread(run))
        };
        let task = self
            .log
            .store()
            .reader()
            .task_for_thread(chat, thread)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let chain = match &task {
            Some(task) => Some(
                neha_record::state::task_chain::resolve(
                    &self.log.store().reader(),
                    self.log.state(),
                    task,
                )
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
                                        !neha_record::state::task_chain::is_claim_run(&parent)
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
        let (deliveries, tainted, external): (Vec<neha_loop::Delivery>, bool, bool) = {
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
            let external = children
                .iter()
                .any(|child| child.external_taint != Some(false));
            let deliveries = children
                .into_iter()
                .map(|run| neha_loop::Delivery {
                    run: run.id,
                    text: crate::run::prompt::delivery_text(&run),
                })
                .collect();
            (deliveries, tainted, external)
        };
        // Reading a tainted child's answer taints the Run, so its next durable
        // write is reviewed. The reply keeps the delivered child ids, and each
        // child persists its own flag, which lets a restart rebuild the same
        // taint from the record.
        if tainted {
            self.tainted = true;
        }
        if external {
            self.external_taint = true;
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
        let mut recorded_calls = Vec::with_capacity(calls.len());
        for call in &calls {
            let value = match self.mcp.mcp_tool(&call.tool) {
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
                Some(_) => json!({
                    "call": call.call,
                    "tool": call.tool,
                    "arguments": call.arguments,
                    "refused": call.refused,
                }),
                None => {
                    let arguments = record_arguments(
                        self.reasoning_redactor,
                        call.server,
                        &call.tool,
                        &call.arguments,
                    )
                    .await;
                    json!({
                        "call": call.call,
                        "tool": call.tool,
                        "arguments": arguments.as_ref(),
                        "refused": call.refused,
                    })
                }
            };
            recorded_calls.push(value);
        }
        let mut data = json!({
            "run": self.log.run,
            "step": step,
            "content": content,
            "calls": recorded_calls,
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
        // Presenting a navigation-only action bar changes nothing and asks
        // nobody; the Space still validates its target when the call runs.
        if neha_loop::tools::is_present_action(&call.tool) {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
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
        if let Some(tool) = self.mcp.mcp_tool(&call.tool).cloned() {
            if !mcp_call_identity_matches(call, &tool) {
                return Ok(neha_loop::Authorization::Refuse(format!(
                    "the MCP server the call was made for no longer offers {:?}",
                    call.tool_name.as_deref().unwrap_or(&call.tool)
                )));
            }
            if tool.computer.is_some() {
                return approve_computer_mcp(self, step, call, action, &tool, skipped, handoff)
                    .await;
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
                let computer =
                    crate::computer_access::resolve_tool_target(&state, run, bot, &call.arguments)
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
            let claim_computer = match &card.lasting_scope {
                Some(ApprovalScope::LocalComputer { computer }) => *computer,
                _ => card.computer,
            };
            let key = (self.log.bot, self.log.acting, claim_computer);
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
        // it; Standard and Minimal prompts leave the card to the User. A
        // review-only card would have run under Standard and falls back to
        // that behavior when the reviewer is unavailable or errors.
        let mut review_reason = None;
        // Another User's Local action is answered by the machine's owner and
        // never handed to a reviewer Model, even if a card claimed otherwise.
        let local_owner_only = matches!(
            &plan,
            ApprovalPlan::Wait(card)
                if self.log.state().read().is_ok_and(|state| {
                    state.computers.get(&card.computer).is_some_and(|view| {
                        view.kind == "local" && view.owner != self.log.acting
                    })
                })
        );
        if !local_owner_only
            && let ApprovalPlan::Wait(card) = &plan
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
                    match crate::run::auto_review::effective_gate(
                        Some(self.log.deps),
                        self.log.acting,
                    )
                    .await
                    {
                        crate::run::auto_review::ApprovalGate::Auto(target) => Some(target),
                        _ => None,
                    }
                }
                _ => None,
            };
            let review_only = card.review_only;
            if let Some(target) = target {
                let decision = crate::run::auto_review::review_call(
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
                match decision {
                    crate::run::auto_review::ReviewDecision::Allow => {
                        // The model judged the state the call was planned in. A
                        // changed approval mode, a newly added explicit Ask rule,
                        // or a conversation that stopped being an attended solo
                        // one while it thought wins over that answer: fall through
                        // and ask the User.
                        let still_allowed = self.log.state().read().is_ok_and(|state| {
                            let computer = state.computers.get(&card.computer);
                            // Another User's Local Computer action is the owner's
                            // answer alone: a reviewer Model never allows it.
                            let local_owner_holds = !computer.is_some_and(|view| {
                                view.kind == "local" && view.owner != self.log.acting
                            });
                            let mode_holds = mode == Some(state.approval_mode(self.log.acting));
                            let ask_rule_holds = state
                                .runs
                                .get(&self.log.run)
                                .zip(state.bots.get(&self.log.bot))
                                .is_some_and(|(run, bot)| {
                                    !approval::explicit_ask_rule_matches(
                                        &state, &self.log, run, bot, call,
                                    )
                                });
                            local_owner_holds && mode_holds && ask_rule_holds
                        });
                        if still_allowed {
                            return Ok(neha_loop::Authorization::Allow(card.dispatched.clone()));
                        }
                    }
                    crate::run::auto_review::ReviewDecision::Ask { reason } => {
                        review_reason = reason;
                    }
                    crate::run::auto_review::ReviewDecision::Error => {
                        if review_only {
                            return Ok(neha_loop::Authorization::Allow(card.dispatched.clone()));
                        }
                    }
                }
            } else if review_only {
                // No usable reviewer falls back to Standard, which allows the
                // action this review-only card was raised to double-check.
                return Ok(neha_loop::Authorization::Allow(card.dispatched.clone()));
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
                let recorded_arguments = record_arguments(
                    self.reasoning_redactor,
                    call.server,
                    &call.tool,
                    &call.arguments,
                )
                .await;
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
                    "arguments": recorded_arguments.as_ref(),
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
                if let Some(draft) = &card.outgoing_draft {
                    data["outgoing_draft"] = json!(draft);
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
        let approvals = self
            .log
            .store()
            .reader()
            .approvals_for_run(self.log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let Some(approval) = approvals
            .into_iter()
            .find(|approval| approval.run == self.log.run && approval.action == action)
        else {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        };
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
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
        let home = crate::computer_access::home_computer(&run, &bot);
        // Space management runs in the Space, not on the Computer the card
        // names as the Run's Home. Revoking a grant must not stop an approved
        // management tool: a Primary Bot has to be able to claim another
        // Computer or move itself off its Home.
        let space_management = approval.reason == ApprovalReason::SpaceManagement;
        // The answer was given for one Computer. A grant the owner revoked
        // while the card waited must not execute, so the target is checked
        // again under the decision that resumes the action.
        if !space_management
            && approval.server.is_none()
            && approval.computer != home
            && crate::computer_access::resolve_run_computer_use(
                &state,
                &run,
                &bot,
                approval.computer,
            ) != Ok(crate::computer_access::ComputerUseKind::Granted)
        {
            return Ok(neha_loop::Authorization::Refuse(
                "the User's Computer Grant was revoked before the action ran".to_owned(),
            ));
        }
        // A Computer MCP card names the Computer's synthetic server id (a card
        // written before it did names none). Its answer must still match the
        // Computer MCP tool the call was made for, and every condition the
        // card was written under is checked again: the owner may have left,
        // disconnected the machine, or moved the Bot while the card waited.
        // Such a call must never run unattended.
        let computer_mcp = call
            .server
            .is_some_and(neha::computer::is_computer_mcp_server)
            || self
                .mcp
                .mcp_tool(&call.tool)
                .is_some_and(|tool| tool.computer.is_some())
            || neha_record::state::approvals::is_legacy_computer_mcp_card(&approval);
        if computer_mcp {
            let Some(tool) = self
                .mcp
                .mcp_tool(&call.tool)
                .filter(|tool| tool.computer.is_some())
            else {
                return Ok(neha_loop::Authorization::Refuse(
                    "the Computer MCP tool is no longer offered to this run".to_owned(),
                ));
            };
            let Some(source) = tool.computer.as_ref().map(|source| source.computer) else {
                return Ok(neha_loop::Authorization::Refuse(
                    "the Computer MCP tool names no Computer".to_owned(),
                ));
            };
            if approval.server.is_some_and(|server| server != tool.server)
                || approval.skill.is_some()
                || approval.script.is_some()
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "the answer names a different kind of action than the Computer MCP call"
                        .to_owned(),
                ));
            }
            if call.server.is_some_and(|known| known != tool.server)
                || call
                    .tool_name
                    .as_deref()
                    .is_some_and(|name| name != tool.tool)
                || approval.tool != tool.tool
                || approval.computer != source
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "the answer names a Computer MCP tool the call no longer names".to_owned(),
                ));
            }
            if let Some(reason) = crate::computer_access::computer_mcp_refusal(
                &state,
                &run,
                &bot,
                self.log.acting,
                source,
                self.log.links(),
            ) {
                return Ok(neha_loop::Authorization::Refuse(reason));
            }
            return allow_for_approval(
                &approval,
                call,
                neha_loop::Dispatched {
                    script: None,
                    mcp: Some(neha_loop::McpIdentity {
                        server: tool.server,
                        tool: tool.tool.clone(),
                    }),
                    computer: Some(source),
                    effective_arguments: None,
                },
            );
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
            let Some(tool) = self.mcp.mcp_tool(&call.tool) else {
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
            return allow_for_approval(
                &approval,
                call,
                neha_loop::Dispatched {
                    script: None,
                    mcp: Some(neha_loop::McpIdentity {
                        server,
                        tool: approval.tool.clone(),
                    }),
                    computer: None,
                    effective_arguments: None,
                },
            );
        }
        let Some(skill) = approval.skill else {
            // A card for a Computer action carries no identity: the recorded
            // action runs the call the record already names.
            //
            // A Computer-local MCP card names no Space server, so the catalog
            // restores its identity here: the action keeps the Computer MCP
            // server and tool the record's reply was made for.
            let mcp = self
                .mcp
                .mcp_tool(&call.tool)
                .filter(|tool| tool.computer.is_some())
                .map(|tool| neha_loop::McpIdentity {
                    server: tool.server,
                    tool: tool.tool.clone(),
                });
            let computer = mcp.as_ref().and_then(|_| {
                self.mcp
                    .mcp_tool(&call.tool)
                    .and_then(|tool| tool.computer.as_ref().map(|source| source.computer))
            });
            return allow_for_approval(
                &approval,
                call,
                neha_loop::Dispatched {
                    script: None,
                    mcp,
                    computer: computer.or(dispatched_computer),
                    effective_arguments: None,
                },
            );
        };
        let trusted = |value: Option<&String>, what: &'static str| {
            value
                .cloned()
                .ok_or_else(|| LoopError::Record(format!("the card names no {what}")))
        };

        allow_for_approval(
            &approval,
            call,
            neha_loop::Dispatched {
                script: Some(neha_loop::ScriptIdentity {
                    skill,
                    name: trusted(approval.script.as_ref(), "script")?,
                    sha256: trusted(approval.script_sha256.as_ref(), "digest")?,
                }),
                mcp: None,
                computer: dispatched_computer,
                effective_arguments: None,
            },
        )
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
            .host()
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
        self.identities.insert(
            action,
            ActionIdentity {
                reads_page: crate::run::auto_review::reads_library_page(&tool, &arguments),
                transfer_from_named: (tool == neha_loop::tools::TRANSFER_FILE)
                    .then(|| {
                        arguments
                            .get("from_computer")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .flatten(),
                tool: tool.clone(),
                server,
                computer: dispatched.computer,
                script_external_read: dispatched.script.as_ref().is_some_and(|script| {
                    let Ok(state) = self.log.state().read() else {
                        // A locked state fails closed: an unread metadata
                        // declaration stays external.
                        return true;
                    };
                    neha_record::state::taint::skill_script_external_read(
                        &state,
                        Some(script.skill),
                        Some(&script.name),
                        Some(script.sha256.as_str()),
                    )
                }),
            },
        );
        let recorded_arguments =
            record_arguments(self.reasoning_redactor, server, &tool, &arguments).await;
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
                    "arguments": recorded_arguments.as_ref(),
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
        let (tool, server, reads_page, transfer_from_named) = match self.identities.get(&action) {
            Some(identity) => (
                identity.tool.clone(),
                identity.server,
                identity.reads_page,
                identity.transfer_from_named.clone(),
            ),
            None => match self.mcp.mcp_tool(&tool) {
                Some(found) => (found.tool.clone(), Some(found.server), false, None),
                None => (tool, None, false, None),
            },
        };
        let created_bot = (tool == neha_loop::tools::SPACE_CREATE_BOT
            && server.is_none()
            && status == RecordedActionStatus::Succeeded
            && !output.truncated)
            .then(|| created_bot_from_output(&output.text))
            .flatten();
        // A result the Run did not write may carry untrusted text from now on.
        // A Library Page counts only when the read succeeded: a refused or
        // missing Page answers an error and never returns a body. Reading a
        // Hosted or Local Computer is aggregate taint but not external taint.
        let identity_script_external = self
            .identities
            .get(&action)
            .is_some_and(|identity| identity.script_external_read);
        let (transfer_outside, script_external, action_taints, external_taint) = self
            .log
            .state()
            .read()
            .map_or((false, identity_script_external, true, true), |state| {
                let run = state.runs.get(&self.log.run);
                let source = self
                    .identities
                    .get(&action)
                    .and_then(|identity| identity.computer)
                    .or_else(|| {
                        run.and_then(|run| {
                            run.actions
                                .iter()
                                .find(|recorded| recorded.id == action)
                                .and_then(|recorded| recorded.computer)
                        })
                    });
                let home = run.and_then(|run| {
                    state
                        .bots
                        .get(&run.bot)
                        .map(|bot| crate::computer_access::home_computer(run, bot))
                });
                let transfer_outside = tool == neha_loop::tools::TRANSFER_FILE
                    && neha_record::state::taint::transfer_source_external(
                        &state,
                        action,
                        transfer_from_named.as_deref(),
                        home,
                    );
                let script_external = identity_script_external
                    || run
                        .and_then(|run| run.actions.iter().find(|recorded| recorded.id == action))
                        .is_some_and(|recorded| {
                            neha_record::state::taint::skill_script_external_read(
                                &state,
                                recorded.skill,
                                recorded.script.as_deref(),
                                recorded.script_sha256.as_deref(),
                            )
                        });
                (
                    transfer_outside,
                    script_external,
                    crate::run::auto_review::action_taints(&state, &tool, server, source, home),
                    crate::run::auto_review::external_read_taints(
                        &state, &tool, server, source, home,
                    ),
                )
            });
        let reads_external = reads_page && status == RecordedActionStatus::Succeeded;
        if action_taints || reads_external || transfer_outside || script_external {
            self.tainted = true;
        }
        if external_taint || reads_external || transfer_outside || script_external {
            self.external_taint = true;
        }
        // The Server answered this Run once; its read-only tools need no
        // second Auto review. Only that path loads the recorded set, so a
        // failure never marks it loaded before the Run is projected.
        if !server.is_some_and(neha::computer::is_computer_mcp_server)
            && self.trusted_mcp.observe(server, status)
        {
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
        if let Some(created) = created_bot {
            self.created_bots.insert(created);
        }
        if !matches!(status, RecordedActionStatus::Succeeded) {
            let status = match status {
                RecordedActionStatus::Failed => BotToolFailureStatus::Failed,
                RecordedActionStatus::TimedOut => BotToolFailureStatus::TimedOut,
                RecordedActionStatus::Unknown => BotToolFailureStatus::Unknown,
                RecordedActionStatus::Succeeded => unreachable!("success was excluded above"),
            };
            self.log
                .host()
                .tool_failure(&tool, server.is_some(), status);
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
            return crate::run::canvas::answer(&self.log, step, call, request).await;
        }
        // The history, Group, and Library tools read the record instead of
        // writing memory, and their answer needs the record reader, not the
        // write lock.
        if matches!(
            request,
            MemoryCall::SearchHistory(_)
                | MemoryCall::ReadHistory(_)
                | MemoryCall::GroupRead(_)
                | MemoryCall::GroupSearch(_)
                | MemoryCall::LibrarySearch(_)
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
            self.log
                .admit_write(true, true)
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?;
        }
        // The plan, the write, and its answer hold the Space's write lock, the
        // same one the command surface takes for a memory removal. Two calls
        // that plan from one projection must not both write: the record would
        // hold an event the projection refuses.
        let _write = self.log.locks().approvals().await;
        let entries = self
            .log
            .store()
            .reader()
            .bot_memories(self.log.bot, false)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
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
            plan_memory_with_entries(
                &state,
                &entries,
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
        if !self.external_taint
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
            crate::run::auto_review::effective_gate(Some(self.log.deps), self.log.acting).await
        else {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        };
        let decision = crate::run::auto_review::review_call(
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
        match decision {
            crate::run::auto_review::ReviewDecision::Ask { reason } => {
                self.write_review_card(step, call, action, skipped, handoff, reason.as_deref())
                    .await?;
                Ok(neha_loop::Authorization::Wait(
                    neha_loop::Dispatched::default(),
                ))
            }
            crate::run::auto_review::ReviewDecision::Allow
            | crate::run::auto_review::ReviewDecision::Error => Ok(
                neha_loop::Authorization::Allow(neha_loop::Dispatched::default()),
            ),
        }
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
        if let Some(request) = self.vault_request_at(step, call).await? {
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
                None => neha_record::store::read::SteerMessages::default(),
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

    async fn load_tools(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &LoadToolsCall,
    ) -> Result<LoadedTools, LoopError> {
        // A call the record already answered answers from that answer and
        // never writes a second event. The Space rebuilds the schemas from the
        // catalog, so a resumed Run reads the tools it had before the wait.
        // The catalog resolves both MCP model names and built-in canonical
        // names, so an old `load_mcp_tools` answer restores the same way.
        if let Some(answer) = self.recorded_answer(step, call)? {
            // A replayed on-demand Computer MCP load must start the server
            // again so its schemas rebuild; a missing name only costs the
            // schema when the server is still unreachable.
            let loaded_names: Vec<String> = serde_json::from_str::<Value>(&answer)
                .ok()
                .and_then(|value| value.get("loaded").and_then(Value::as_array).cloned())
                .map(|loaded| {
                    loaded
                        .iter()
                        .filter_map(|name| name.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if !self.mcp.pending_computer_groups().is_empty()
                && loaded_names
                    .iter()
                    .any(|name| self.mcp.resolve(name).is_none())
            {
                let pending = self.mcp.pending_computer_groups().to_vec();
                for group in pending {
                    let _ = self.discover_pending_computer_server(&group).await;
                    if loaded_names
                        .iter()
                        .all(|name| self.mcp.resolve(name).is_some())
                    {
                        break;
                    }
                }
            }
            let tools = self.recorded_loaded_tools(&answer);
            return Ok(LoadedTools {
                text: answer,
                tools,
            });
        }
        // A configured Computer MCP server that was not warmed within the
        // short discovery budget stays a pending catalog group. Naming its
        // `computer:<server>` group here starts it with the full cold-start
        // budget and loads every tool it lists.
        let mut effective = request.clone();
        let mut expanded = Vec::with_capacity(request.tools.len());
        let mut errors: Vec<Value> = Vec::new();
        for name in &request.tools {
            let Some(group) = self.mcp.pending_computer_group(name).cloned() else {
                expanded.push(name.clone());
                continue;
            };
            match self.discover_pending_computer_server(&group).await {
                Ok(()) => {
                    let server_id =
                        neha::computer::computer_mcp_server_id(group.computer, &group.server);
                    expanded.extend(self.mcp.model_names_for_server(server_id));
                }
                Err(error) => errors.push(json!({"server": name, "error": error})),
            }
        }
        effective.tools = expanded;
        let mut loaded = self.mcp.load(&effective);
        if !errors.is_empty()
            && let Ok(mut value) = serde_json::from_str::<Value>(&loaded.text)
        {
            value["errors"] = Value::Array(errors);
            loaded.text = value.to_string();
        }
        let draft = self.memory_answered(step, call, &loaded.text)?;
        self.log.append(vec![draft]).await?;
        // Loading a schema asks no approval, starts no action, and leaves the
        // Run's taint unchanged: the Model only learns tool definitions.
        Ok(LoadedTools {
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
            let group = neha_record::state::StateAccess::is_threaded_container(&*state, run.chat);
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
        let system = self.refresh_instruction().await;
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
pub fn deliveries_in_thread(
    state: &State,
    parent: Id,
    candidates: Vec<RunView>,
    chain: Option<&neha_record::state::TaskChain>,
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
                        || neha_record::state::StateAccess::container_kind(&*state, candidate.chat)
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
