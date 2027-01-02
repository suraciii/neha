//! The Run recorder that records steps, actions, and tool answers.
//!
//! [`RunRecorder`] implements the Model loop's [`Recorder`] contract over
//! one [`RunLog`], and holds the state one Run accumulates across steps.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use neha::computer::{ActionStatus, Picture, ToolOutput};
use neha::id::Id;
use neha::model::WebActivityRecord;
use neha::record::{
    ActionRefusalReason, ActionStatus as RecordedActionStatus, ApprovalMode, ApprovalReason,
    ApprovalScope, Author, CardData, Caution, EventDraft, EventKind, PlanUpdated,
    QUESTION_CARD_KIND, QuestionRequested,
};
use neha::surface::ThinkingLevel;
use neha_loop::model::{Message as LoopMessage, Role as LoopRole};
use neha_loop::tools::{LoadToolsCall, MemoryCall, PlanCall, SubagentCall};
use neha_loop::{
    BudgetExceeded, BudgetPressure, CompactionMode, LoadedTools, LoopError, QuestionAnswer,
    RecordedCall as LoopCall, Recorder, VaultAnswer,
};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::{RunView, State, StateAccess as _};
use neha_record::store::read::{BotReplyQuery, PendingDeliveryQuery};
use serde_json::{Value, json};

use crate::approval::{cautions_for_call_with_script, skill_script_is_read_only};
use crate::memory::{
    MemoryWrite, memory_entries_for_call, plan_memory_with_entries_for_taint, run_may_mutate_memory,
};
use crate::ports::{BotToolFailureStatus, RunWebSearchRefresh};

use super::RunLog;
use super::answers::{approval_summary_with, created_bot_from_output};
use super::approval::{self, ApprovalPlan};
use super::approval_card::{
    ApprovalCardCall, ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy, ReasoningRedactor,
    allow_for_approval, record_approval_requested, record_arguments, run_auto_review,
    scrub_display_text, unattended_expired_wait_refusal,
};
use super::compaction::{
    Compactor, append_compacted_references, cap_mid_run_cut, mid_run_cut, summary_message,
};
use super::mcp::{ToolCatalog, mcp_call_identity_matches};
use super::state::{ActionIdentity, CallIndex, InstructionState, TrustedMcp};

#[cfg(feature = "test-support")]
use super::{memory_pause, subagent_pause};

/// The recorded refusal for an in-flight call to the retired
/// `delete_credential` tool.
///
/// A Run that planned the call before the upgrade still replays it; the Bot
/// gets a plain refusal instead of deleting a credential, and the User removes
/// it in Vault settings.
const DELETE_CREDENTIAL_REFUSAL: &str =
    "Bots cannot delete Vault credentials; ask the user to remove it in Vault settings.";

/// The sentence a delivery Run reads instead of ending silently.
///
/// The Run read a finished Subagent's work the User asked for; ending with the
/// silent sentinel would swallow the only answer the User gets.
const SILENT_REPLY_NUDGE: &str = "You just read a Subagent's finished work. Answer the User now with the outcome and where the deliverable is; do not end with NO_REPLY.";

/// Whether a delivery Run still owes the User its plain answer.
///
/// Deliberately narrow: it covers a Run the Space started only to hand one
/// finished Subagent's work to a private Chat, and asks whether that delivery
/// is still the whole of what the User is waiting for. Anything that already
/// spoke to the User, delegates more work, or leaves another child working is a
/// step toward the answer, not the answer.
fn delivery_owes_the_user_an_answer(state: &State, run: Id) -> bool {
    let Some(view) = state.runs.get(&run) else {
        return false;
    };
    // Only a delivery to a private Chat answers one User turn nobody else
    // reads; a Group or Board Thread shows the child's work itself.
    if view.origin != neha::record::RunOrigin::SubagentDelivery
        || view.origin_automation.is_some()
        || neha_record::state::StateAccess::container_kind(state, view.chat)
            != Some(neha_record::state::ContainerKind::Chat)
    {
        return false;
    }
    // A Handoff or a presented Card already changed what the User sees, so a
    // silent end is accounted for there.
    if state.run_handed_off_without_later_steer(run)
        || state.view_presented_view_card_without_later_steer(view)
    {
        return false;
    }
    // A Run that spawned or continued a child is still working: the answer it
    // read is an intermediate result it reports later. Refused calls and
    // MCP-owned tools with matching names never started a Subagent.
    if state.run_replies(run).iter().any(|reply| {
        reply.calls.iter().any(|call| {
            call.server.is_none()
                && call.refused.is_none()
                && (call.tool == neha::tool::SUBAGENT_SPAWN
                    || call.tool == neha::tool::SUBAGENT_SEND)
        })
    }) {
        return false;
    }
    // A child still working will report something the User waits for, so this
    // reply is not that report either. Match `deliveries_in_thread` by using
    // `run_thread_id` so 1:1 Chat siblings from earlier turns share `None`.
    let thread = state.run_thread_id(view);
    !state.runs.values().any(|run| {
        run.subagent.is_some()
            && run.status.is_active()
            && run.bot == view.bot
            && run.chat == view.chat
            && run.acting == view.acting
            && state.run_thread_id(run) == thread
    })
}

/// Whether a delivery among `readable` is one this request did not read.
///
/// A sibling the User waits on is still unread, so a reply that reads only part
/// of the delivered work is a step toward the answer rather than the answer.
fn an_unread_delivery_remains(readable: &[RunView], consumed: &[Id]) -> bool {
    readable.iter().any(|child| !consumed.contains(&child.id))
}

/// Returns the refusal a retired Vault tool call records, when the tool is
/// retired.
fn retired_vault_refusal(tool: &str) -> Option<&'static str> {
    (tool == neha_loop::tools::DELETE_CREDENTIAL).then_some(DELETE_CREDENTIAL_REFUSAL)
}

/// Returns the refusal a document tool call records, when it cannot run.
///
/// Rendering needs a Model that reads images; every document tool needs a
/// Local or Hosted engine. Both are decided before approval or dispatch.
fn document_refusal(
    tool: &str,
    arguments: &Value,
    reads_images: bool,
    ssh: bool,
) -> Option<String> {
    if !neha::tool::is_document(tool) {
        return None;
    }
    let input = arguments
        .get("input")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if neha::tool::is_document_render(tool) && !reads_images {
        return Some(format!(
            "cannot render \"{input}\": the current Model does not accept images; skip visual rendering and verify structure with Python instead."
        ));
    }
    if ssh {
        let verb = if neha::tool::is_document_render(tool) {
            "render"
        } else if neha::tool::is_document_convert(tool) {
            "convert"
        } else {
            "recalculate"
        };
        return Some(format!(
            "cannot {verb} \"{input}\": the document engine is unavailable on an SSH Computer; use a Local or Hosted Computer, or verify structure with Python on that host instead."
        ));
    }
    None
}

/// Whether a built-in tool is served by the Space and asks no approval.
///
/// Presenting a navigation-only action bar or declarative view Card changes
/// nothing; the Bot template tools and `skill_save` are guarded by their own
/// Space entry points, which validate, scan, and stage a Card or a draft that
/// the owner must confirm. None of them reaches a Computer or raises an
/// Approval card, so a Run with no Computer or a read-only approval mode can
/// still call them.
fn space_served_without_approval(tool: &str) -> bool {
    neha_loop::tools::is_present_action(tool)
        || neha_loop::tools::is_present_card(tool)
        || neha_loop::tools::is_present_task_status(tool)
        || neha_loop::tools::is_present_widget(tool)
        || neha_loop::tools::is_bot_template(tool)
        || neha_loop::tools::is_skill_save(tool)
}

/// Default debounce window before a newly arrived user Steer preempts an
/// in-flight Model attempt that has not yet streamed visible text.
pub const DEFAULT_STEER_PREEMPT_DEBOUNCE: std::time::Duration =
    std::time::Duration::from_millis(1_200);

/// Records the steps and actions of one run.
pub struct RunRecorder<'a, 'b> {
    pub log: RunLog<'a>,
    /// The resolved Model name captured with every reply.
    pub model_name: String,
    /// The thinking level captured with every reply.
    pub thinking_level: Option<ThinkingLevel>,
    /// The Vault-aware scrubber used before reasoning reaches the Store.
    pub reasoning_redactor: Option<&'b dyn ReasoningRedactor>,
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
    pub pending_control_request: Option<String>,
    /// Whether the run's takeover wait was recorded with its request.
    pub recorded_control_request_wait: bool,
    /// The Model calls a compaction makes, on the run's own Provider.
    pub compactor: Compactor<'b>,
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
    /// The web routing context the loop re-plans before every Model step.
    ///
    /// A recorder that does not drive a conversational Model loop leaves it
    /// `None`; the loop then keeps the plan the Run started with.
    pub web_search: Option<RunWebSearchRefresh>,
    /// Set to `true` by the Model adapter once the current in-flight attempt
    /// emits its first non-empty visible text increment.
    pub visible_text_seen: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// How long to coalesce rapid follow-up Steers before preempting an
    /// in-flight Pre-Text Model attempt.
    pub steer_preempt_debounce: std::time::Duration,
    /// Tracks completed steps and compaction for periodic Task status
    /// reminders on long Group/Board Runs.
    pub task_reminder: crate::run::prompt::TaskReminderState,
}

impl RunRecorder<'_, '_> {
    /// Rebuilds the instruction from the record as it stands now.
    ///
    /// The MCP catalog is fixed for the Run and sits among the static tool
    /// instructions, so a rebuilt prompt keeps the same prefix ordering as the
    /// one it replaces.
    async fn fresh_instruction(&self) -> crate::run::prompt::BuiltSystemPrompt {
        let catalog = self.mcp.prompt_catalog();
        let bot_memories = self
            .log
            .store()
            .reader()
            .bot_memories(self.log.parts.bot, true)
            .await
            .unwrap_or_default();
        crate::run::prompt::prompt_parts_for_with_previews_and_memories_and_capabilities(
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
            self.log.parts.capabilities,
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
        self.instruction.set(fresh.text, fresh.static_bytes)
    }

    /// Rebuilds the frozen instruction after a compaction replaced history.
    pub async fn refresh_instruction(&mut self) -> String {
        let refreshed = Box::pin(self.fresh_instruction()).await;
        self.instruction
            .replace(refreshed.text, refreshed.static_bytes)
    }

    /// Returns where the static prefix of the current instruction ends, in
    /// bytes, when known.
    pub fn static_system_bytes(&self) -> Option<usize> {
        self.instruction.static_bytes()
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
                }
                text
            } else {
                continue;
            };
            let files = match projected.messages.get(&message) {
                Some(view) => projected.file_views(view).into_iter().cloned().collect(),
                None => continue,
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

    /// Decides one `web_fetch` call before any Computer resolution or ordinary
    /// approval planning.
    ///
    /// The page read is served by the Space, so the only boundary is the
    /// anti-exfiltration gate: the URL must be a plain http(s) URL with no
    /// embedded credentials, it must carry no Vault secret in raw or
    /// percent-decoded form, and once the Run has read outside content an
    /// ungrounded host asks its User once or goes to Auto review.
    async fn approve_web_fetch(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<neha_loop::Authorization, LoopError> {
        // A denial in this Run already answered the same URL: the Model cannot
        // turn it into a loop of one-time cards.
        if self.log.state().read().is_ok_and(|state| {
            state.was_denied_in_run(self.log.run, &call.tool, call.server, &call.arguments)
        }) {
            return Ok(neha_loop::Authorization::Refuse(
                "You already tried this action and the user denied it. Do not retry it.".to_owned(),
            ));
        }
        let Some(raw) = call.arguments.get("url").and_then(Value::as_str) else {
            return Ok(neha_loop::Authorization::Refuse(
                "web_fetch needs a URL".to_owned(),
            ));
        };
        let target = match neha_loop::tools::validate_web_fetch_url(raw) {
            Ok(target) => target,
            Err(reason) => return Ok(neha_loop::Authorization::Refuse(reason)),
        };
        let refusal = match web_fetch_url_secret(self.reasoning_redactor, &target.url).await {
            WebUrlSecret::Clean => None,
            WebUrlSecret::Found => Some(
                "the web_fetch URL carries a Vault secret, so it was not fetched".to_owned(),
            ),
            WebUrlSecret::Unverified => Some(
                "the Space could not verify the web_fetch URL against its Vault, so it was not fetched"
                    .to_owned(),
            ),
        };
        if let Some(reason) = refusal {
            return Ok(neha_loop::Authorization::Refuse(reason));
        }
        // A Run that never read outside content has nothing to exfiltrate and
        // reads the page directly.
        if !self.external_taint {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // A host the owner wrote, a finished web search returned, or a recorded
        // web activity named is already grounded: reading it asks nothing.
        let grounded = crate::run::auto_review::grounded_web_hosts_for_log(&self.log).await;
        if grounded.contains(&target.host) {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        let (mode, minimal_may_skip, computer, bot, chat) = {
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
            (
                state.approval_mode(self.log.acting),
                approval::minimal_prompts_may_skip_with_taint(&state, run, self.external_taint),
                crate::computer_access::home_computer(run, bot),
                bot.id,
                run.chat,
            )
        };
        let mut review_reason = None;
        let mut review_unavailable = false;
        let mut review_failed = false;
        match web_fetch_gate(mode, self.external_taint, minimal_may_skip) {
            WebFetchGate::Allow => {
                return Ok(neha_loop::Authorization::Allow(
                    neha_loop::Dispatched::default(),
                ));
            }
            WebFetchGate::Card => {}
            WebFetchGate::Review => {
                match run_auto_review(
                    &self.log,
                    self.reasoning_redactor,
                    self.meter.as_deref(),
                    &call.tool,
                    None,
                    &call.arguments,
                    AutoReviewPolicy {
                        allow_without_target: false,
                        allow_on_error: false,
                    },
                )
                .await?
                {
                    AutoReviewOutcome::Allow { reviewed: true } => {
                        // The reviewer judged the state the gate read. A mode
                        // change while it thought wins over that answer: only
                        // an Auto mode still in force trusts the Allow.
                        let still_allowed = self.log.state().read().is_ok_and(|state| {
                            state.approval_mode(self.log.acting) == ApprovalMode::Auto
                        });
                        if still_allowed {
                            return Ok(neha_loop::Authorization::Allow(
                                neha_loop::Dispatched::default(),
                            ));
                        }
                    }
                    // The strict policy above never allows without a reviewer;
                    // an answer with no review falls through to the card.
                    AutoReviewOutcome::Allow { reviewed: false } => {}
                    AutoReviewOutcome::Ask {
                        reason,
                        review_unavailable: unavailable,
                        review_failed: failed,
                    } => {
                        review_reason = reason;
                        review_unavailable = unavailable;
                        review_failed = failed;
                    }
                }
            }
        }
        // The review can wait. A Pod that began draining meanwhile records no
        // card; the new owner makes the same one-time decision.
        if self.log.pod_draining() {
            return Err(LoopError::Draining);
        }
        let index = self.call_index(step, call)?;
        let draft = web_fetch_card_draft(
            bot,
            computer,
            chat,
            &target.url,
            review_reason,
            review_unavailable,
            review_failed,
        );
        if let Some(refusal) = record_approval_requested(
            &self.log,
            self.reasoning_redactor,
            ApprovalCardCall {
                call,
                step,
                action,
                index,
                skipped,
                handoff,
            },
            draft,
        )
        .await?
        {
            return Ok(neha_loop::Authorization::Refuse(refusal));
        }
        Ok(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        ))
    }

    /// The finished Subagent Runs this Run may read now.
    ///
    /// One authority for both [`Recorder::deliveries`] and the silent-reply
    /// guard: they must agree on which children count as read, or a Run would
    /// answer the User while a delivery it can see stays unread.
    async fn readable_deliveries(&self) -> Result<Vec<RunView>, LoopError> {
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
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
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
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        Ok(deliveries_in_thread(
            &state,
            self.log.run,
            candidates,
            chain.as_ref(),
            allowed.as_ref(),
        ))
    }
    /// Records the answer of one `ping_user` call, refusing Subagents and
    /// targets that cannot read the Conversation.
    async fn ping_user(
        &mut self,
        step: u32,
        call: &LoopCall,
        _kind: neha::record::SummonKind,
        reason: &str,
        users: &[Id],
    ) -> Result<ToolOutput, LoopError> {
        let _write = self.log.locks().approvals().await;
        if let Some(recorded) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(recorded));
        }
        let refusal = |message: &str| {
            format!(
                "{} {message}",
                crate::run::execute::PING_USER_REFUSAL_PREFIX
            )
        };
        let answer = 'answer: {
            let Some(cleaned_reason) = scrub_display_text(
                self.reasoning_redactor,
                reason,
                neha::record::MAX_SUMMON_REASON_CHARS,
            )
            .await
            else {
                break 'answer refusal("the reason could not be recorded");
            };
            if cleaned_reason.trim().is_empty() {
                break 'answer refusal("the reason could not be recorded");
            }
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&self.log.run) else {
                break 'answer refusal("the Run is gone");
            };
            if run.subagent.is_some() || run.origin == neha::record::RunOrigin::Subagent {
                break 'answer refusal("Subagents cannot summon Users");
            }
            let chat = run.chat;
            if let Some(one_to_one) = state.chats.get(&chat) {
                if let Some(user) = users.iter().find(|user| **user != one_to_one.owner) {
                    break 'answer refusal(&format!(
                        "a 1:1 Chat can only summon its owner, not {user}"
                    ));
                }
            } else {
                for user in users {
                    if !state.users.contains_key(user) {
                        break 'answer refusal("ping_user names an unknown User");
                    }
                    if !state.reads_conversation(chat, *user) {
                        break 'answer refusal(
                            "ping_user names a User who cannot read this Conversation",
                        );
                    }
                }
            }
            "Recorded. The User will see this request when you finish.".to_owned()
        };
        let draft = self.memory_answered(step, call, &answer)?;
        self.log.append(vec![draft]).await?;
        Ok(ToolOutput::full(answer))
    }

    /// Returns the structured refusal when this action was stopped because its
    /// target Windows desktop is locked.
    ///
    /// The preflight, replan, and dispatch refusals all share the exact
    /// sentence from [`neha::computer::windows_desktop_locked_refusal`], so
    /// matching it once at the single result funnel catches every path that
    /// stops an app call before it reaches the desktop.
    fn desktop_locked_refusal(
        &self,
        action: Id,
        tool: &str,
        server: Option<Id>,
        status: ActionStatus,
        error: Option<&str>,
        output: &str,
    ) -> Option<(ActionRefusalReason, Id)> {
        if status != ActionStatus::Failed || server.is_some() || !neha::tool::is_app_tool(tool) {
            return None;
        }
        let state = self.log.state().read().ok()?;
        let run = state.runs.get(&self.log.run)?;
        let bot = state.bots.get(&run.bot)?;
        let home = crate::computer_access::home_computer(run, bot);
        let target = self
            .identities
            .get(&action)
            .and_then(|identity| identity.computer)
            .or_else(|| {
                run.actions
                    .iter()
                    .find(|recorded| recorded.id == action)
                    .and_then(|recorded| recorded.computer)
            })
            .unwrap_or(home);
        let computer = state.computers.get(&target)?;
        let refusal = neha::computer::windows_desktop_locked_refusal(&computer.name);
        (error == Some(refusal.as_str()) || output == refusal)
            .then_some((ActionRefusalReason::DesktopLocked, target))
    }

    /// Records the answer to a plan call the surface refuses.
    ///
    /// The refusal changes no work progress, but the call still needs a
    /// recorded result so recovery and wait-resume replay the exact text
    /// instead of treating the call as unfinished. The caller already holds
    /// the approval write lock.
    async fn plan_refused(
        &mut self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<ToolOutput, LoopError> {
        let draft = self.memory_answered(step, call, answer)?;
        self.log.append(vec![draft]).await?;

        Ok(ToolOutput::full(answer.to_owned()))
    }
}

/// What the anti-exfiltration gate decided for one `web_fetch` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebFetchGate {
    /// Read the page without asking.
    Allow,
    /// Hand the call to the review Model under Auto review.
    Review,
    /// Write one one-time approval card.
    Card,
}

/// Decides how one `web_fetch` call passes the anti-exfiltration gate.
///
/// A Run without external taint reads any validated URL. A tainted Run reads a
/// grounded host directly and asks about every other host: Auto review judges
/// it, a Minimal prompts Run skips only where
/// [`approval::minimal_prompts_may_skip_with_taint`] allows it (the owner's
/// watched solo work), and Standard shows a one-time card.
fn web_fetch_gate(
    mode: ApprovalMode,
    external_taint: bool,
    minimal_may_skip: bool,
) -> WebFetchGate {
    if !external_taint {
        return WebFetchGate::Allow;
    }
    match mode {
        ApprovalMode::Auto => WebFetchGate::Review,
        ApprovalMode::NeverAsk if minimal_may_skip => WebFetchGate::Allow,
        ApprovalMode::NeverAsk | ApprovalMode::Standard => WebFetchGate::Card,
    }
}

/// The refusal a resumed hard-boundary answer reads when replanning still
/// waits for a card. The reason chooses the domain-specific wording; a different
/// reason means the original answer cannot stand in for the new confirmation.
fn replan_refusal(
    approval_reason: ApprovalReason,
    card_reason: ApprovalReason,
    platform_os: Option<&str>,
    is_windows: bool,
    computer_name: &str,
) -> String {
    if card_reason != approval_reason {
        return if matches!(
            approval_reason,
            ApprovalReason::AppAccess | ApprovalReason::AppForeground
        ) {
            approval::APP_APPROVAL_RECONFIRM.to_owned()
        } else {
            approval::COMPUTER_PERMISSION_RECONFIRM.to_owned()
        };
    }
    match approval_reason {
        ApprovalReason::ComputerPermission => {
            approval::computer_permission_still_missing(platform_os, is_windows, computer_name)
        }
        ApprovalReason::AppAccess => approval::APP_ACCESS_STILL_MISSING.to_owned(),
        ApprovalReason::AppForeground => approval::APP_FOREGROUND_STILL_MISSING.to_owned(),
        _ => unreachable!("only hard-boundary reasons are replanned"),
    }
}

/// The readable summary of one planned card.
///
/// Application consent is about one named application rather than a tool
/// prefix or working directory. Other cards keep the shared deterministic
/// summary, including resolved app targets and permission-guide sentences.
fn approval_card_summary(
    call: &LoopCall,
    card: &approval::ApprovalCard,
    style: neha::folder::PathStyle,
) -> String {
    if let Some(summary) = application_summary(card.reason, card.app.as_ref()) {
        return summary;
    }
    approval_summary_with(call, card.cwd.as_deref(), style, card.app_context.as_ref())
}

/// The readable summary of one application-consent card, when it is one.
fn application_summary(
    reason: ApprovalReason,
    app: Option<&neha::record::ApprovalApp>,
) -> Option<String> {
    use neha_record::approval_text::{clip_summary, sanitize_text};

    let app = app?;
    match reason {
        ApprovalReason::AppAccess => {
            let mut text = format!("Allow {}", sanitize_text(app.app_name.trim()));
            if let Some(title) = app
                .window_title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
            {
                text.push_str(" · ");
                text.push_str(&sanitize_text(title));
            }
            Some(clip_summary(&text))
        }
        ApprovalReason::AppForeground => Some(clip_summary(&format!(
            "Bring {} to the front",
            sanitize_text(app.app_name.trim())
        ))),
        _ => None,
    }
}

/// Builds the one-time approval card draft for an ungrounded `web_fetch`.
///
/// The card shares the URL outside the Chat, so it carries
/// [`Caution::SharesData`], and it never offers a lasting scope: an "Always
/// allow" for `web_fetch` would turn the whole anti-exfiltration gate off.
fn web_fetch_card_draft(
    bot: Id,
    computer: Id,
    chat: Id,
    url: &str,
    review_reason: Option<String>,
    review_unavailable: bool,
    review_failed: bool,
) -> ApprovalCardDraft {
    let summary = neha_record::approval_text::clip_summary(&format!(
        "web_fetch: {}",
        neha_record::approval_text::sanitize_text(url)
    ));
    ApprovalCardDraft {
        lasting_scope: None,
        lasting_scope_display: None,
        review_reason,
        review_unavailable,
        review_failed,
        ..ApprovalCardDraft::new(
            bot,
            computer,
            chat,
            neha::tool::WEB_FETCH.to_owned(),
            summary,
            ApprovalReason::Review,
            vec![Caution::SharesData],
        )
    }
}

/// The outcome of checking one `web_fetch` URL against the Run's Vault values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebUrlSecret {
    /// No Vault value matched the URL.
    Clean,
    /// A Vault value matched the URL, raw or percent-decoded.
    Found,
    /// The Space could not name every Vault value the Run may reach.
    Unverified,
}

/// Returns whether one `web_fetch` URL carries a Vault secret.
///
/// Both the raw URL and its percent-decoded form are scrubbed, so an encoded
/// secret is caught as surely as a plain one. A Space that cannot name every
/// Vault value fails closed: the URL is never sent out unverified.
async fn web_fetch_url_secret(redactor: Option<&dyn ReasoningRedactor>, url: &str) -> WebUrlSecret {
    let Some(redactor) = redactor else {
        // A recorder without a redactor has no Vault to compare against; the
        // Space's execution layer repeats the same check before any request.
        return WebUrlSecret::Clean;
    };
    let texts = vec![url.to_owned(), percent_decode_url(url)];
    let Some(scrubbed) = redactor.review_texts(texts.clone()).await else {
        return WebUrlSecret::Unverified;
    };
    if scrubbed
        .iter()
        .zip(&texts)
        .any(|(clean, original)| clean != original)
    {
        WebUrlSecret::Found
    } else {
        WebUrlSecret::Clean
    }
}

/// Scrubs one loop refusal before it is written into `RunReply`.
///
/// A refusal can quote tool input (for example malformed widget HTML), so it
/// passes through the same Vault redactor as recorded arguments. A Space that
/// cannot name every secret fails closed to a static sentence instead of
/// persisting unverified text.
async fn record_refusal(
    redactor: Option<&dyn ReasoningRedactor>,
    refused: Option<&str>,
) -> Option<String> {
    const WITHHELD: &str =
        "call refused (details withheld because the Vault could not be verified)";
    let text = refused?;
    match redactor {
        Some(redactor) => match redactor.review_texts(vec![text.to_owned()]).await {
            Some(mut texts) => texts.pop().or_else(|| Some(WITHHELD.to_owned())),
            None => Some(WITHHELD.to_owned()),
        },
        None => Some(text.to_owned()),
    }
}

/// Decodes one URL's `%xx` escapes once, leaving malformed escapes as written.
pub(super) fn percent_decode_url(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            )
            && let Ok(byte) = u8::try_from(high * 16 + low)
        {
            decoded.push(byte);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Marks the Run tainted as soon as one reply records web activity.
///
/// The Run is marked at both levels before any of the reply's calls asks
/// approval, so a write or a page read in the same step sees the outside
/// content. An empty list leaves the flags as they are.
fn apply_web_activity_taint(
    tainted: &mut bool,
    external_taint: &mut bool,
    web_activities: &[WebActivityRecord],
) {
    if !web_activities.is_empty() {
        *tainted = true;
        *external_taint = true;
    }
}

/// Adds the recorded web activities to a reply or step event payload.
///
/// The empty list is omitted so an ordinary step keeps its exact earlier
/// shape.
fn with_web_activities(data: &mut Value, web_activities: &[WebActivityRecord]) {
    if !web_activities.is_empty() {
        data["web_activities"] = json!(web_activities);
    }
}

impl Recorder for RunRecorder<'_, '_> {
    async fn cancelled(&mut self) -> bool {
        self.log.state().read().is_ok_and(|state| {
            !state
                .runs
                .get(&self.log.run)
                .is_some_and(|run| run.status.is_active())
        })
    }

    async fn draining(&mut self) -> bool {
        self.log.pod_draining() || self.log.is_closed()
    }

    async fn budget_exceeded(&mut self) -> Option<BudgetExceeded> {
        self.log.budget_exceeded().await
    }

    async fn budget_pressure(&mut self) -> BudgetPressure {
        self.log.budget_pressure().await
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

    async fn has_unread_steers(&mut self, consumed_steers: &[Id]) -> bool {
        self.log.state().read().is_ok_and(|state| {
            state
                .unconsumed_steers(self.log.run)
                .iter()
                .any(|id| !consumed_steers.contains(id))
        })
    }

    async fn instruction(&mut self) -> Result<Option<String>, LoopError> {
        // The instruction was frozen at Run start; only a compaction, which
        // cut away the history it described, replaces it.
        Ok(self.instruction.take_refreshed())
    }

    async fn instruction_static_bytes(&mut self) -> Option<usize> {
        self.instruction.static_bytes()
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

    async fn step_reminder(&mut self) -> Result<Option<String>, LoopError> {
        if !self.task_reminder.should_check() {
            return Ok(None);
        }
        let task = crate::run::prompt::load_thread_task(
            self.log.store().backend(),
            self.log.state(),
            self.log.run,
        )
        .await;
        Ok(self.task_reminder.evaluate(task.as_ref()))
    }

    async fn web_search_plan(&mut self) -> Result<Option<neha_loop::WebSearchStepPlan>, LoopError> {
        let Some(refresh) = self.web_search.as_ref() else {
            return Ok(None);
        };
        let Some(plan) = self
            .log
            .deps
            .model
            .refresh_run_web_search(
                self.log.state(),
                &refresh.provider,
                &refresh.model,
                refresh.chat,
                refresh.acting,
            )
            .await
        else {
            return Ok(None);
        };
        Ok(Some(neha_loop::WebSearchStepPlan {
            native_web_search: plan.native_web_search,
            offer_web_search: plan.offer_web_search,
            offer_web_fetch: plan.offer_web_fetch,
        }))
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
        already_seen: &[Id],
    ) -> Result<Vec<neha_loop::Steer>, LoopError> {
        let mut inputs = self.steer_inputs().await?;
        if !already_seen.is_empty() {
            inputs.retain(|(steer, _)| !already_seen.contains(&steer.message));
        }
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
                    steer
                        .text
                        .push_str(crate::run::prompt::NON_VISION_USER_TURN_NOTE);
                    noted = true;
                }
            } else {
                let loaded = budget.load_files(&files, self.log.blobs()).await;
                steer.pictures = loaded.pictures;
                for file in &files {
                    if crate::run::prompt::is_vision_image(&file.media_type) {
                        crate::run::prompt::mark_inline_picture_pointer(
                            &mut steer.text,
                            file,
                            &loaded.attached,
                        );
                    }
                }
            }
            steers.push(steer);
        }
        Ok(steers)
    }

    async fn wait_for_steer_preemption(&self, already_seen: &[Id]) {
        let has_new_steer = || {
            self.log.state().read().is_ok_and(|state| {
                state
                    .unconsumed_steers(self.log.run)
                    .iter()
                    .any(|id| !already_seen.contains(id))
            })
        };
        let mut events = self.log.events().subscribe();
        if !has_new_steer() {
            let run_str = self.log.run.to_string();
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if event.kind == EventKind::RunSteered
                            && event.data.get("run").and_then(Value::as_str)
                                == Some(run_str.as_str())
                            && has_new_steer()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if has_new_steer() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        std::future::pending::<()>().await;
                        return;
                    }
                }
            }
        }
        if !self.steer_preempt_debounce.is_zero() {
            self.log
                .plane
                .clock()
                .sleep(self.steer_preempt_debounce)
                .await;
        }
        // If the Model started streaming visible reply text before or during
        // the debounce window, let the attempt finish uninterrupted instead of
        // discarding a nearly-done answer.
        if self
            .visible_text_seen
            .load(std::sync::atomic::Ordering::Acquire)
        {
            std::future::pending::<()>().await;
        }
    }

    fn note_steer_preemption(&self, step: u32, estimated_input_tokens: u64) {
        tracing::info!(
            target: "neha::runs",
            event = "run.steer.preempted",
            run_id = %self.log.run,
            step,
            model = %self.model_name,
            protocol = ?self.compactor.protocol,
            preempted_unbilled_estimate = estimated_input_tokens,
            "preempted in-flight Model attempt before visible text for a new user Steer"
        );
    }

    async fn deliveries(&mut self) -> Result<Vec<neha_loop::Delivery>, LoopError> {
        let children = self.readable_deliveries().await?;
        let (deliveries, tainted, external): (Vec<neha_loop::Delivery>, bool, bool) = {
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

    async fn silent_reply_nudge(&mut self, consumed_deliveries: &[Id]) -> Option<String> {
        // The delivery read below is async, so the record lock is released
        // before it: the guard re-reads State on its own.
        let owed = self
            .log
            .state()
            .read()
            .is_ok_and(|state| delivery_owes_the_user_an_answer(&state, self.log.run));
        if !owed {
            return None;
        }
        // A sibling the User waits on is still unread, so this reply cannot be
        // the whole answer: the next request carries that sibling too.
        let readable = self.readable_deliveries().await.ok()?;
        if an_unread_delivery_remains(&readable, consumed_deliveries) {
            return None;
        }
        Some(SILENT_REPLY_NUDGE.to_owned())
    }

    async fn step(
        &mut self,
        step: u32,
        usage: neha::usage::Usage,
        tool_calls: u32,
        skipped: Vec<neha::record::SkippedCall>,
        web_activities: Vec<WebActivityRecord>,
    ) -> Result<(), LoopError> {
        let mut data = json!({
            "run": self.log.run,
            "step": step,
            "usage": usage,
            "tool_calls": tool_calls,
            "skipped": skipped,
        });
        with_web_activities(&mut data, &web_activities);
        self.log
            .append(vec![self.log.bot_draft(EventKind::RunStep, data)])
            .await?;
        self.task_reminder.note_step();
        Ok(())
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
        web_activities: Vec<WebActivityRecord>,
    ) -> Result<(), LoopError> {
        // A vendor-native search or page read is content outside the Space's
        // own machines. The Run is tainted before any of this reply's calls
        // asks approval, so a write or a page read in the same step already
        // sees the outside content.
        apply_web_activity_taint(&mut self.tainted, &mut self.external_taint, &web_activities);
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
            let refused = record_refusal(self.reasoning_redactor, call.refused.as_deref()).await;
            let resolved_mcp = if call.refused.is_none() {
                if let Some(tool) = self.mcp.mcp_tool(&call.tool) {
                    (!self.mcp.is_unavailable_in_window(&call.tool)).then_some(tool)
                } else if neha_loop::tools::is_call_mcp_tool(&call.tool) {
                    neha_loop::tools::unwrap_call_mcp_tool(&call.arguments)
                        .ok()
                        .filter(|gateway| !self.mcp.is_unavailable_in_window(&gateway.tool))
                        .and_then(|gateway| self.mcp.resolve_mcp_target(&gateway.tool))
                } else {
                    None
                }
            } else {
                None
            };
            let value = match resolved_mcp {
                // A call that never runs keeps the name the Model used: its
                // started and finished actions carry no server identity either.
                // A `call_mcp_tool` call records the real target server and
                // tool identity while keeping `model_name: "call_mcp_tool"` and
                // its wrapper arguments so replay matches the declared tool.
                Some(tool) => json!({
                    "call": call.call,
                    "tool": tool.tool,
                    "server": tool.server,
                    "model_name": call.tool,
                    "arguments": call.arguments,
                    "refused": refused,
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
                        "refused": refused,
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
        with_web_activities(&mut data, &web_activities);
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
        // A public web search is a read-only Space tool: it runs on no Computer
        // and asks nobody, except that a query carrying a Vault secret (or one
        // that cannot be checked against the Vault) is refused before any
        // ActionStarted event is recorded. Its result still taints the Run when
        // the action finishes.
        if call.server.is_none() && call.tool == neha::tool::WEB_SEARCH {
            if let Some(query) = call.arguments.get("query").and_then(Value::as_str) {
                let refusal = match web_fetch_url_secret(self.reasoning_redactor, query).await {
                    WebUrlSecret::Clean => None,
                    WebUrlSecret::Found => Some(
                        "the web_search query carries a Vault secret, so it was not searched"
                            .to_owned(),
                    ),
                    WebUrlSecret::Unverified => Some(
                        "the Space could not verify the web_search query against its Vault, so it was not searched"
                            .to_owned(),
                    ),
                };
                if let Some(reason) = refusal {
                    return Ok(neha_loop::Authorization::Refuse(reason));
                }
            }
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // A web page read is served by the Space too. Its anti-exfiltration
        // gate runs before any Computer resolution or ordinary approval
        // planning, so a Computer being offline, first-used, or granted never
        // decides it.
        if call.server.is_none() && call.tool == neha::tool::WEB_FETCH {
            return Box::pin(self.approve_web_fetch(step, call, action, skipped, handoff)).await;
        }
        // Listing the Computers a Run may use reads the projection and wakes
        // nothing, so it asks nobody.
        if call.tool == neha_loop::tools::LIST_COMPUTERS {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // Document tools need a vision Model for rendering and a Local or
        // Hosted engine. Both refusals land before approval or a Computer is
        // touched, so no engine work is spent on a render that cannot succeed.
        if call.server.is_none() && neha::tool::is_document(&call.tool) {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let ssh = state
                .runs
                .get(&self.log.run)
                .and_then(|run| {
                    let bot = state.bots.get(&run.bot)?;
                    let computer = crate::computer_access::resolve_tool_target(
                        &state,
                        run,
                        bot,
                        &call.arguments,
                    )
                    .ok()?;
                    let view = state.computers.get(&computer)?;
                    Some(view.kind == "ssh")
                })
                .unwrap_or(false);
            if let Some(refusal) = document_refusal(
                &call.tool,
                &call.arguments,
                self.log.parts.capabilities.reads_images,
                ssh,
            ) {
                return Ok(neha_loop::Authorization::Refuse(refusal));
            }
        }
        if neha_loop::tools::is_space_management(&call.tool) {
            return Box::pin(self.approve_space_management(step, call, action, skipped, handoff))
                .await;
        }
        // Creating a private Board or private Group with this Bot is gated at
        // its Space entry point to an owner's 1:1 attended Chat; when the Run
        // read external content, Auto review / the User confirms it first.
        if call.server.is_none() && neha_loop::tools::is_self_container(&call.tool) {
            if let Some(wait) = self
                .tainted_self_container_wait(step, call, action, skipped, handoff)
                .await?
            {
                return Ok(wait);
            }
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // Presenting a navigation-only action bar or declarative view Card
        // changes nothing and asks nobody; the Space still validates and
        // redacts its input when the call runs. The Bot template tools and
        // `skill_save` are Space operations guarded at their own entry points:
        // they validate and scan their input and stage a draft the owner
        // confirms, so they ask no approval.
        if call.server.is_none() && space_served_without_approval(&call.tool) {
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
            if matches!(
                call.tool.as_str(),
                neha_loop::tools::TASK_ATTACH | neha_loop::tools::TASK_SET_STATE
            ) && let Some(wait) = self
                .cross_container_write_wait(step, call, action, skipped, handoff)
                .await?
            {
                return Ok(wait);
            }
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // Automation is a record operation authorized at its entry point.
        if neha_loop::tools::is_automation(&call.tool) {
            // A Run that read untrusted text asks before it can plant work the
            // User did not ask for. A listing changes nothing and asks nobody.
            if call.tool != neha_loop::tools::AUTOMATION_LIST
                && let Some(wait) = self
                    .tainted_automation_wait(step, call, action, skipped, handoff)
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
        if call.server.is_none() && neha_loop::tools::is_control_request(&call.tool) {
            return Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            ));
        }
        // Resolve either a `call_mcp_tool` gateway call or a direct `mcp__*`
        // call to its real target `ExposedMcpTool` BEFORE approval, so every
        // consent card, rule, Auto review, Vault redaction, taint check, and
        // AppCard runs on the real server and tool identity with zero bypass.
        // Boxing the inner approval futures keeps `approve`'s debug poll frame
        // small on Tokio worker stacks.
        let resolved_mcp_approval: Option<(super::mcp::ExposedMcpTool, Option<LoopCall>)> =
            if neha_loop::tools::is_call_mcp_tool(&call.tool) {
                let gateway = match neha_loop::tools::unwrap_call_mcp_tool(&call.arguments) {
                    Ok(gateway) => gateway,
                    Err(error) => return Ok(neha_loop::Authorization::Refuse(error)),
                };
                if self.mcp.is_unavailable_in_window(&gateway.tool) {
                    return Ok(neha_loop::Authorization::Refuse(format!(
                        "MCP tool {:?} is currently unavailable",
                        gateway.tool
                    )));
                }
                let Some(tool) = self.mcp.resolve_mcp_target(&gateway.tool).cloned() else {
                    return Ok(neha_loop::Authorization::Refuse(format!(
                        "MCP tool {:?} is not available; call `load_tools` to find available tools",
                        gateway.tool
                    )));
                };
                if !mcp_call_identity_matches(call, &tool) {
                    return Ok(neha_loop::Authorization::Refuse(format!(
                        "the MCP server the call was made for no longer offers {:?}",
                        call.tool_name.as_deref().unwrap_or(&tool.tool)
                    )));
                }
                if let Err(error) = super::mcp::validate_mcp_gateway_arguments(
                    &tool.input_schema,
                    &gateway.arguments,
                ) {
                    return Ok(neha_loop::Authorization::Refuse(error));
                }
                let unwrapped_call = LoopCall {
                    call: call.call.clone(),
                    tool: tool.model_name.clone(),
                    server: Some(tool.server),
                    tool_name: Some(tool.tool.clone()),
                    arguments: gateway.arguments,
                    refused: None,
                };
                Some((tool, Some(unwrapped_call)))
            } else if self.mcp.is_unavailable_in_window(&call.tool) {
                return Ok(neha_loop::Authorization::Refuse(format!(
                    "MCP tool {:?} is currently unavailable",
                    call.tool
                )));
            } else if let Some(tool) = self.mcp.mcp_tool(&call.tool).cloned() {
                if !mcp_call_identity_matches(call, &tool) {
                    return Ok(neha_loop::Authorization::Refuse(format!(
                        "the MCP server the call was made for no longer offers {:?}",
                        call.tool_name.as_deref().unwrap_or(&call.tool)
                    )));
                }
                Some((tool, None))
            } else {
                None
            };
        if let Some((tool, unwrapped)) = resolved_mcp_approval {
            if self.mcp.is_deferred_mcp(&tool.model_name) {
                let (is_subagent, thread) = self
                    .log
                    .state()
                    .read()
                    .ok()
                    .and_then(|state| {
                        let run = state.runs.get(&self.log.run)?;
                        Some((run.subagent.is_some(), state.run_thread_id(run)))
                    })
                    .unwrap_or((false, None));
                if !is_subagent && let Ok(mut runtime) = self.log.parts.runtime.lock() {
                    runtime.tool_windows.record_recent_mcp(
                        self.log.bot,
                        self.log.chat,
                        thread,
                        self.log.acting,
                        std::slice::from_ref(&tool.model_name),
                    );
                }
            }
            let effective = unwrapped.as_ref().unwrap_or(call);
            if tool.computer.is_some() {
                return Box::pin(
                    self.approve_computer_mcp(step, effective, action, &tool, skipped, handoff),
                )
                .await;
            }
            return Box::pin(self.approve_mcp(step, effective, action, &tool, skipped, handoff))
                .await;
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
                let computer = crate::computer_access::resolve_call_target(
                    &state,
                    run,
                    bot,
                    &call.tool,
                    &call.arguments,
                    self.log.links(),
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
        // so a refusal the User already made, an SSH host, or a draining
        // Worker always wins. The planner marks the cards a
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
            && (card.reason == neha::record::ApprovalReason::FirstUseLocal
                || (card.reason == neha::record::ApprovalReason::AppAccess
                    && card.app.as_ref().is_some_and(|app| app.also_allow_local)))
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
            ApprovalPlan::Wait(card)
                if card.reason == neha::record::ApprovalReason::FirstUseLocal
                    || (card.reason == neha::record::ApprovalReason::AppAccess
                        && card.app.as_ref().is_some_and(|app| app.also_allow_local))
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
        let mut review_unavailable = false;
        let mut review_failed = false;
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
            let review_only = card.review_only;
            match run_auto_review(
                &self.log,
                self.reasoning_redactor,
                self.meter.as_deref(),
                &call.tool,
                None,
                &call.arguments,
                AutoReviewPolicy {
                    allow_without_target: review_only,
                    allow_on_error: review_only,
                },
            )
            .await?
            {
                AutoReviewOutcome::Allow { reviewed } => {
                    if !reviewed {
                        // No usable reviewer falls back to Standard, which
                        // allows the action this review-only card was raised to
                        // double-check.
                        return Ok(neha_loop::Authorization::Allow(card.dispatched.clone()));
                    }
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
                                crate::computer_access::resolve_run_computer_use(
                                    &state,
                                    run,
                                    bot,
                                    card.computer,
                                )
                                .is_ok()
                                    && !approval::explicit_ask_rule_matches_on(
                                        &state,
                                        &self.log,
                                        run,
                                        bot,
                                        card.computer,
                                        call,
                                    )
                            });
                        local_owner_holds && mode_holds && ask_rule_holds
                    });
                    if still_allowed {
                        return Ok(neha_loop::Authorization::Allow(card.dispatched.clone()));
                    }
                }
                AutoReviewOutcome::Ask {
                    reason,
                    review_unavailable: unavailable,
                    review_failed: failed,
                } => {
                    review_reason = reason;
                    review_unavailable = unavailable;
                    review_failed = failed;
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
                // A script's read-only declaration vouches only for the exact
                // bytes the card will run, so the caution lookup uses the
                // dispatched identity, not the call's skill and script names.
                // An unavailable state fails closed to the "cannot be undone"
                // caution; the card and its first-use gate are unchanged.
                let script_read_only = card.dispatched.script.as_ref().is_some_and(|script| {
                    self.log
                        .state()
                        .read()
                        .is_ok_and(|state| skill_script_is_read_only(&state, script))
                });
                // A card that approves a copy records both ends now: the
                // precheck resolved the source when it planned the card, and
                // dispatch copies from that identifier. A Computer renamed
                // while the card waits therefore cannot move the bytes to
                // another host. A card about an SSH Computer records the
                // settings it was made for, and a copy's card records the
                // source end's settings as well, so dispatch compares both
                // ends before moving bytes.
                let summary = approval_card_summary(call, &card, card.path_style);
                let draft = ApprovalCardDraft {
                    ambiguous: card.ambiguous,
                    rule: card.rule,
                    lasting_scope: card.lasting_scope,
                    lasting_scope_display: card.lasting_scope_display,
                    grant_folder: card.grant_folder,
                    read_grant_folder: card.read_grant_folder,
                    transfer_from: card.transfer_from,
                    cwd: card.cwd.clone(),
                    path_style: Some(card.path_style),
                    ssh_settings: card.ssh_settings,
                    transfer_from_settings: card.transfer_from_settings,
                    skill: skill_id,
                    script: script_name,
                    script_sha256,
                    review_reason: review_reason.clone(),
                    review_unavailable,
                    review_failed,
                    http_fill_origin: card.http_fill_origin.clone(),
                    app: card.app.clone(),
                    outgoing_draft: card.outgoing_draft.clone(),
                    ..ApprovalCardDraft::new(
                        card.bot,
                        card.computer,
                        card.chat,
                        call.tool.clone(),
                        summary,
                        card.reason,
                        cautions_for_call_with_script(
                            &call.tool,
                            &call.arguments,
                            card.path_style,
                            script_read_only,
                        ),
                    )
                };
                if let Some(refusal) = record_approval_requested(
                    &self.log,
                    self.reasoning_redactor,
                    ApprovalCardCall {
                        call,
                        step,
                        action,
                        index,
                        skipped,
                        handoff,
                    },
                    draft,
                )
                .await?
                {
                    return Ok(neha_loop::Authorization::Refuse(refusal));
                }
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
        // Read and validate the card's Computer against the Run's current Home
        // and Grant in one short state scope: no state guard may cross the
        // replan await below, or this future stops being `Send`.
        let (run, bot, home) = {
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
            // names as the Run's Home. Revoking a grant must not stop an
            // approved management tool: a Primary Bot has to be able to claim
            // another Computer or move itself off its Home.
            let space_management = approval.reason == ApprovalReason::SpaceManagement;
            // A web page read or self-container creation runs in the Space,
            // never on a Computer, so its one-time answer asks no Computer
            // Grant and names no Computer to act on even when the Bot's Home
            // Computer changed while the card waited.
            if approval.server.is_none()
                && (call.tool == neha::tool::WEB_FETCH
                    || approval.tool == neha::tool::WEB_FETCH
                    || neha_loop::tools::is_self_container(&call.tool)
                    || neha_loop::tools::is_task(&call.tool))
            {
                if is_cross_container_write_tool(&call.tool)
                    && !(approval.decided == Some(true)
                        && approval.tool == call.tool
                        && approval.arguments == call.arguments)
                {
                    return Ok(neha_loop::Authorization::Refuse(
                        "the approval does not match this cross-container write, so it was not run"
                            .to_owned(),
                    ));
                }
                return allow_for_approval(&approval, call, neha_loop::Dispatched::default());
            }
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
            (run, bot, home)
        };
        // A system-permission or application-consent card is planned at a hard
        // boundary. Its Allow records that consent, but the action must still
        // pass the ordinary planner again before dispatch; otherwise the answer
        // would skip a later confirmation the User never saw. This runs after
        // the card's Computer and Grant were revalidated, and the replan must
        // name that same Computer: an old answer never authorizes another
        // machine after the Bot moved or its Home changed.
        if matches!(
            approval.reason,
            ApprovalReason::ComputerPermission
                | ApprovalReason::AppAccess
                | ApprovalReason::AppForeground
        ) {
            let plan = approval::plan_approval_async(&self.log, call).await?;
            // Read the current Home after the replan awaited: a Bot that moved
            // while the replan ran must not let the stale pre-replan Home pass
            // the target check below.
            let current_home = {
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
                crate::computer_access::home_computer(run, bot)
            };
            return match plan {
                ApprovalPlan::Allow(dispatched) => {
                    if !approval::permission_target_matches(
                        dispatched.computer,
                        current_home,
                        approval.computer,
                    ) {
                        return Ok(neha_loop::Authorization::Refuse(
                            approval::COMPUTER_PERMISSION_TARGET_CHANGED.to_owned(),
                        ));
                    }
                    allow_for_approval(&approval, call, dispatched)
                }
                ApprovalPlan::Refuse(reason) => Ok(neha_loop::Authorization::Refuse(reason)),
                ApprovalPlan::Wait(card) => {
                    if !approval::permission_target_matches(
                        Some(card.computer),
                        current_home,
                        approval.computer,
                    ) {
                        return Ok(neha_loop::Authorization::Refuse(
                            approval::COMPUTER_PERMISSION_TARGET_CHANGED.to_owned(),
                        ));
                    }
                    let links = self.log.links();
                    let platform_os = links.platform_os(approval.computer);
                    let is_windows = neha::computer::is_windows_platform(
                        platform_os,
                        links.path_style(approval.computer),
                    );
                    let computer_name = self
                        .log
                        .state()
                        .read()
                        .ok()
                        .and_then(|state| {
                            state
                                .computers
                                .get(&approval.computer)
                                .map(|view| view.name.clone())
                        })
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| "This computer".to_owned());
                    Ok(neha_loop::Authorization::Refuse(replan_refusal(
                        approval.reason,
                        card.reason,
                        platform_os,
                        is_windows,
                        &computer_name,
                    )))
                }
            };
        }
        // Unwrap a `call_mcp_tool` gateway call so resumed approval checks verify
        // the real target MCP tool, server identity, and unwrapped arguments
        // (including any edited outgoing draft values).
        let gateway_unwrapped = if neha_loop::tools::is_call_mcp_tool(&call.tool) {
            let gateway = match neha_loop::tools::unwrap_call_mcp_tool(&call.arguments) {
                Ok(gateway) => gateway,
                Err(error) => return Ok(neha_loop::Authorization::Refuse(error)),
            };
            if self.mcp.is_unavailable_in_window(&gateway.tool) {
                return Ok(neha_loop::Authorization::Refuse(format!(
                    "MCP tool {:?} is currently unavailable",
                    gateway.tool
                )));
            }
            Some(gateway)
        } else {
            if self.mcp.is_unavailable_in_window(&call.tool) {
                return Ok(neha_loop::Authorization::Refuse(format!(
                    "MCP tool {:?} is currently unavailable",
                    call.tool
                )));
            }
            None
        };
        let resolved_mcp_tool = match gateway_unwrapped.as_ref() {
            Some(gateway) => self.mcp.resolve_mcp_target(&gateway.tool),
            None => self.mcp.mcp_tool(&call.tool),
        };
        let effective_call_for_approval;
        let approval_call: &LoopCall = match (gateway_unwrapped.as_ref(), resolved_mcp_tool) {
            (Some(gateway), Some(tool)) => {
                effective_call_for_approval = LoopCall {
                    call: call.call.clone(),
                    tool: tool.model_name.clone(),
                    server: call.server,
                    tool_name: call.tool_name.clone(),
                    arguments: gateway.arguments.clone(),
                    refused: call.refused.clone(),
                };
                &effective_call_for_approval
            }
            (Some(gateway), None) => {
                effective_call_for_approval = LoopCall {
                    call: call.call.clone(),
                    tool: gateway.tool.clone(),
                    server: call.server,
                    tool_name: call.tool_name.clone(),
                    arguments: gateway.arguments.clone(),
                    refused: call.refused.clone(),
                };
                &effective_call_for_approval
            }
            (None, _) => call,
        };
        // A Computer MCP card names the Computer's synthetic server id (a card
        // written before it did names none). Its answer must still match the
        // Computer MCP tool the call was made for, and every condition the
        // card was written under is checked again: the owner may have left,
        // disconnected the machine, or moved the Bot while the card waited.
        // Such a call must never run unattended.
        let computer_mcp = call
            .server
            .is_some_and(neha::computer::is_computer_mcp_server)
            || resolved_mcp_tool.is_some_and(|tool| tool.computer.is_some());
        if computer_mcp {
            let Some(tool) = resolved_mcp_tool.filter(|tool| tool.computer.is_some()) else {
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
            let refusal = {
                let state = self
                    .log
                    .state()
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                crate::computer_access::computer_mcp_refusal(
                    &state,
                    &run,
                    &bot,
                    self.log.acting,
                    source,
                    self.log.links(),
                )
            };
            if let Some(reason) = refusal {
                return Ok(neha_loop::Authorization::Refuse(reason));
            }
            return allow_for_approval(
                &approval,
                approval_call,
                neha_loop::Dispatched {
                    script: None,
                    mcp: Some(neha_loop::McpIdentity {
                        server: tool.server,
                        tool: tool.tool.clone(),
                    }),
                    computer: Some(source),
                    effective_arguments: None,
                    approved_http_origin: None,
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
            let Some(tool) = resolved_mcp_tool else {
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
                approval_call,
                neha_loop::Dispatched {
                    script: None,
                    mcp: Some(neha_loop::McpIdentity {
                        server,
                        tool: approval.tool.clone(),
                    }),
                    computer: None,
                    effective_arguments: None,
                    approved_http_origin: None,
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
            let mcp = resolved_mcp_tool
                .filter(|tool| tool.computer.is_some())
                .map(|tool| neha_loop::McpIdentity {
                    server: tool.server,
                    tool: tool.tool.clone(),
                });
            let computer = mcp.as_ref().and_then(|_| {
                resolved_mcp_tool
                    .and_then(|tool| tool.computer.as_ref().map(|source| source.computer))
            });
            return allow_for_approval(
                &approval,
                approval_call,
                neha_loop::Dispatched {
                    script: None,
                    mcp,
                    computer: computer.or(dispatched_computer),
                    effective_arguments: None,
                    approved_http_origin: None,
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
                approved_http_origin: None,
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
            && neha_loop::tools::is_control_request(&tool)
            && let Ok(neha_loop::tools::Call::Space(neha_loop::tools::SpaceCall::ControlRequest {
                reason,
            })) = neha_loop::tools::parse(&tool, &arguments.to_string())
        {
            self.pending_control_request = Some(reason);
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
        let output = output.sanitize_nul();
        let error = error.map(neha::computer::sanitize_nul);
        let action_status = status;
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
        let refused = self.desktop_locked_refusal(
            action,
            &tool,
            server,
            action_status,
            error.as_deref(),
            &output.text,
        );
        let mut finished = json!({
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
        });
        if let Some((reason, computer)) = refused {
            finished["refused_reason"] = json!(reason);
            finished["refused_computer"] = json!(computer);
        }
        let mut drafts = self.log.take_card(action);
        // A Card staged under a command-plane lock (a Skill save's library
        // lock) keeps that lock until this append commits: no command can
        // settle the Card or reuse the state the tool read before the append
        // lands, and a failed attempt drops the guard here.
        let _card_locks = self.log.take_card_locks(action);
        drafts.push(self.log.bot_draft(EventKind::ActionFinished, finished));
        // A served takeover request records its wait in the same append as
        // its result: a restart between them would lose the Card, and the
        // run's wait must name the request an answer binds to. A refused or
        // failed call clears `pending_control_request` without parking the Run.
        if let Some(text) = self.pending_control_request.take()
            && matches!(status, RecordedActionStatus::Succeeded)
        {
            let request = Id::new();
            let mut data = json!({
                "run": self.log.run,
                "reason": neha::record::RunWaitReason::ControlRequest,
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
            self.recorded_control_request_wait = true;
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
        if matches!(
            request,
            MemoryCall::CanvasRead { .. } | MemoryCall::CanvasEdit(_)
        ) {
            return crate::run::canvas::answer(&self.log, step, call, request).await;
        }
        // `ping_user` records only its answer here; the final completion
        // attaches the summon to the Message it belongs to.
        if let MemoryCall::PingUser {
            kind,
            reason,
            users,
        } = request
        {
            return self.ping_user(step, call, *kind, reason, users).await;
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
        // fresh write would be refused for an inactive Member.
        if let Some(answer) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(answer));
        }
        // A fresh memory write appends the Bot's own record entry, so it
        // crosses the same admission gate as any other Space mutation; `list`
        // is a read and needs no admission. This path does not pass
        // `action_started`, so the gate owns the member check too.
        if matches!(
            request,
            MemoryCall::Remember { .. } | MemoryCall::Forget { .. }
        ) {
            self.log
                .admit_write(true)
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?;
        }
        // The plan, the write, and its answer hold the Space's write lock, the
        // same one the command surface takes for a memory removal. Two calls
        // that plan from one projection must not both write: the record would
        // hold an event the projection refuses.
        let _write = self.log.locks().approvals().await;
        let named: Vec<Id> = match request {
            MemoryCall::Remember { replaces, .. } => replaces.clone(),
            MemoryCall::Forget { ids, .. } => ids.clone(),
            _ => Vec::new(),
        };
        let reader = self.log.store().reader();
        let entries = memory_entries_for_call(&reader, self.log.bot, &named)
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
            plan_memory_with_entries_for_taint(
                &state,
                &entries,
                self.log.bot,
                self.log.acting,
                chat,
                self.log.run,
                request,
                self.external_taint,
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
        if call.tool == neha_loop::tools::CANVAS_EDIT {
            return Ok(self
                .cross_container_write_wait(step, call, action, skipped, handoff)
                .await?
                .unwrap_or(neha_loop::Authorization::Allow(
                    neha_loop::Dispatched::default(),
                )));
        }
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
        // Non-User Runs and unattended Bot handoffs cannot mutate Guidelines
        // (or Notes while externally tainted); skip auto-review and Approval
        // cards so `plan_memory_with_entries_for_taint` returns its
        // deterministic refusal.
        let origin_blocked = self.log.state().read().is_ok_and(|state| {
            state
                .runs
                .get(&self.log.run)
                .is_some_and(|run| !run_may_mutate_memory(run.origin, run.origin_attended))
        });
        if origin_blocked {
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
        match run_auto_review(
            &self.log,
            self.reasoning_redactor,
            self.meter.as_deref(),
            &call.tool,
            None,
            &call.arguments,
            AutoReviewPolicy {
                allow_without_target: true,
                allow_on_error: true,
            },
        )
        .await?
        {
            AutoReviewOutcome::Ask {
                reason,
                review_unavailable,
                review_failed,
            } => {
                self.write_review_card(
                    step,
                    call,
                    action,
                    skipped,
                    handoff,
                    reason.as_deref(),
                    review_unavailable,
                    review_failed,
                )
                .await
            }
            AutoReviewOutcome::Allow { .. } => Ok(neha_loop::Authorization::Allow(
                neha_loop::Dispatched::default(),
            )),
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
        let target = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            if run.subagent.is_some() {
                None
            } else {
                let chat = run.chat;
                let thread = state
                    .is_threaded_container(chat)
                    .then(|| state.run_thread(run));
                Some((chat, thread))
            }
        };
        let Some((chat, thread)) = target else {
            return self
                .plan_refused(
                    step,
                    call,
                    "The plan was not changed: a Subagent does not set work progress.",
                )
                .await;
        };
        if let Some(thread) = thread {
            let task = self
                .log
                .store()
                .reader()
                .task_for_thread(chat, thread)
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?;
            if let Some(task) = task
                && task.archived_at.is_none()
                && let Some(owner) = task.assignee.or(task.claimed_by)
                && owner != self.log.bot
                && task.active_run != Some(self.log.run)
            {
                return self
                    .plan_refused(
                        step,
                        call,
                        "The plan was not changed: this Task is assigned to another Bot.",
                    )
                    .await;
            }
        }
        let data = PlanUpdated {
            chat,
            thread,
            run: Some(self.log.run),
            step: Some(step),
            call: Some(call.call.clone()),
            entries: request.entries.clone(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        self.log
            .append(vec![self.log.bot_draft(EventKind::PlanUpdated, data)])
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
        // `delete_credential` is retired from the built-in tools. A Run in
        // flight across the upgrade may still replay the call; record a plain
        // refusal as its tool result instead of removing a credential or
        // failing the Run.
        if let Some(refusal) = retired_vault_refusal(&call.tool) {
            let answer = refusal.to_owned();
            self.answer_vault_call(step, call, &answer).await?;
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
            Ok(neha_loop::tools::VaultCall::Delete { .. }) => {
                // `delete_credential` is retired from the built-in tools. A
                // Run in flight across the upgrade may still replay the call;
                // record a plain refusal as its tool result instead of
                // removing a credential or failing the Run.
                let answer = DELETE_CREDENTIAL_REFUSAL.to_owned();
                self.answer_vault_call(step, call, &answer).await?;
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
                state.question_answer_with(self.log.run, step, &call.call, |answer_id, _chat| {
                    answer_message
                        .messages
                        .get(&answer_id)
                        .map(|message| answer_message.model_text(message))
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
        if let Some(refusal) = unattended_expired_wait_refusal(&self.log).await? {
            return Ok(QuestionAnswer::Refused(refusal));
        }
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
        offered: &[neha_loop::model::ToolSpec],
    ) -> Result<LoadedTools, LoopError> {
        // A call the record already answered answers from that answer and
        // never writes a second event. The Space rebuilds the schemas from the
        // catalog, so a resumed Run reads the tools it had before the wait.
        // The catalog resolves both MCP model names and built-in canonical
        // names.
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
        let mut attempted_pending: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for name in &request.tools {
            let Some(group) = self.mcp.pending_computer_group(name).cloned() else {
                expanded.push(name.clone());
                continue;
            };
            let canonical_group = group.server_name.to_ascii_lowercase();
            if !attempted_pending.insert(canonical_group) {
                continue;
            }
            match self.discover_pending_computer_server(&group).await {
                Ok(()) => {
                    let server_id =
                        neha::computer::computer_mcp_server_id(group.computer, &group.server);
                    expanded.extend(self.mcp.model_names_for_server(server_id));
                }
                Err(error) => errors.push(json!({"server": name, "error": error})),
            }
        }
        if let Some(group_name) = request.group.as_deref().map(str::trim)
            && let Some(group) = self.mcp.pending_computer_group(group_name).cloned()
            && attempted_pending.insert(group.server_name.to_ascii_lowercase())
            && let Err(error) = self.discover_pending_computer_server(&group).await
        {
            errors.push(json!({"server": group_name, "error": error}));
        }
        effective.tools = expanded;
        let offered_names: std::collections::HashSet<&str> =
            offered.iter().map(|spec| spec.name.as_str()).collect();
        let mut loaded = self.mcp.load_with_offered(&effective, &offered_names);
        if !errors.is_empty()
            && let Ok(mut value) = serde_json::from_str::<Value>(&loaded.text)
        {
            value["errors"] = Value::Array(errors);
            loaded.text = value.to_string();
        }
        let draft = self.memory_answered(step, call, &loaded.text)?;
        self.log.append(vec![draft]).await?;
        // Record loaded built-in group tools (for cross-Turn inheritance within
        // the same Compaction Window) and loaded deferred MCP tools (for
        // post-compaction carry-over), resilient to Hot State reply eviction.
        let (is_subagent, thread) = self
            .log
            .state()
            .read()
            .ok()
            .and_then(|state| {
                let run = state.runs.get(&self.log.run)?;
                Some((run.subagent.is_some(), state.run_thread_id(run)))
            })
            .unwrap_or((false, None));
        if !is_subagent {
            let builtin_names: Vec<String> = loaded
                .specs
                .iter()
                .filter(|spec| self.mcp.builtin_spec(&spec.name).is_some())
                .map(|spec| spec.name.clone())
                .collect();
            let deferred_mcp_names: Vec<String> = loaded
                .model_names
                .iter()
                .filter(|name| self.mcp.is_deferred_mcp(name))
                .cloned()
                .collect();
            if let Ok(mut runtime) = self.log.parts.runtime.lock() {
                runtime.tool_windows.record_loaded_builtins(
                    self.log.bot,
                    self.log.chat,
                    thread,
                    self.log.acting,
                    &builtin_names,
                );
                runtime.tool_windows.record_recent_mcp(
                    self.log.bot,
                    self.log.chat,
                    thread,
                    self.log.acting,
                    &deferred_mcp_names,
                );
            }
        }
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
        mode: CompactionMode,
        retain_tokens: u32,
    ) -> Result<Option<neha_loop::Compaction>, LoopError> {
        // A Subagent has no Chat history to compact: its context is only its
        // delegated input, and pruning stays with the loop.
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
        // Two single slots per Run: the proactive pressure compaction, which
        // the pre-run compaction shares, and the passive `ContextTooLong`
        // recovery. A pressure attempt, or a pre-run summary that failed, uses
        // up only its own slot, so the recovery a later refusal asks for still
        // runs. The loop names the slot explicitly: a tiny window's pressure
        // retention share can also be zero tokens, so a zero retained tail
        // does not mean recovery.
        let attempted = match mode {
            CompactionMode::Overflow => self.compactor.overflow_attempted,
            CompactionMode::Pressure => self.log.attempted.load(Ordering::SeqCst),
        };
        if attempted {
            return Ok(None);
        }
        let (
            chat,
            bot,
            thread,
            progress_thread,
            cutoff,
            group,
            user_cutoff,
            origin,
            origin_attended,
        ) = {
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
            let progress_thread = group.then(|| state.run_thread(run));
            let user_cutoff =
                neha_record::store::read::user_message_cutoff_for_run(run.origin, run.seq);
            (
                run.chat,
                run.bot,
                thread,
                progress_thread,
                cutoff,
                group,
                user_cutoff,
                run.origin,
                run.origin_attended,
            )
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
        // The Bot-reply gate keeps the event history for proactive pressure
        // compaction: every Bot write in the Thread after the prior summary
        // counts, even when a later human write reuses the same Message ID.
        // An overflow retry after a Provider `ContextTooLarge` error bypasses
        // that gate so a Run that already compacted proactively (with a
        // retained tail) can still recover by compacting down to zero tail.
        let bot_replied = match (mode, prior.as_ref()) {
            (CompactionMode::Overflow, _) | (_, None) => true,
            (CompactionMode::Pressure, Some(view)) => self
                .log
                .store()
                .reader()
                .bot_replied_since(BotReplyQuery {
                    chat: self.log.chat,
                    thread,
                    after: super::compaction_reply_anchor(view, cutoff),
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
        let Some((cut, summarized)) = mid_run_cut(messages, visible, first, retain_tokens)
            .and_then(|(cut, summarized)| {
                cap_mid_run_cut(cut, summarized, messages, visible, user_cutoff)
            })
        else {
            return Ok(None);
        };
        // The cut is eligible: the slot is taken only now, so an ineligible cut
        // consumes no attempt.
        match mode {
            CompactionMode::Overflow => self.compactor.overflow_attempted = true,
            CompactionMode::Pressure => {
                if self.log.attempted.swap(true, Ordering::SeqCst) {
                    return Ok(None);
                }
            }
        }
        // The boundary is the summarized prompt entry's own record cursor.
        let up_to_seq = visible[summarized - 1].seq;
        let up_to_at = Some(visible[summarized - 1].at);
        // One silent turn writes what the Bot has not written down; then the
        // summary replaces the Chat history before the cut. Non-User Runs and
        // Runs that read untrusted external tool output or a tainted Subagent
        // delivery skip silent flush so untrusted or unattended runs never
        // alter memory silently.
        if !self.tainted && run_may_mutate_memory(origin, origin_attended) {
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
                .write_notes(
                    &self.compactor,
                    &flush_messages,
                    tools,
                    &catalog,
                    self.instruction.static_bytes(),
                )
                .await;
        }
        // The summary replays the Run's own system prompt, offered tools, and
        // the messages before the cut, then appends its instruction, so the
        // Provider's warm KV cache is reused instead of inserting a new system
        // prompt at the front of the request.
        let Some(summary) = self
            .compactor
            .summarize(
                messages
                    .first()
                    .filter(|message| message.role == LoopRole::System),
                &messages[1..cut],
                tools,
                self.instruction.static_bytes(),
            )
            .await
        else {
            return Ok(None);
        };
        let summary = self.compactor.bound_summary(summary);
        let summary = Box::pin(append_compacted_references(
            self.log.store(),
            self.log.state(),
            chat,
            thread,
            self.log.acting,
            up_to_seq,
            summary,
        ))
        .await;
        // Post-admission: the committed summary must strictly replace more
        // tokens than the span it removes. The whole projected prompt is read
        // with the same system-plus-tools measurement the Run's trigger uses.
        let before_span_tokens = neha_loop::estimate_tokens(&messages[1..cut], &[]);
        let replacement = summary_message(&summary, up_to_seq, up_to_at);
        let after_summary_tokens =
            neha_loop::estimate_tokens(std::slice::from_ref(&replacement), &[]);
        let projected: Vec<LoopMessage> = std::iter::once(replacement)
            .chain(messages[cut..].iter().cloned())
            .collect();
        let system = messages
            .first()
            .filter(|message| message.role == LoopRole::System);
        let after_total_tokens = neha_loop::estimate_tokens_with_system(system, &projected, tools);
        if !self.compactor.admit_compaction(
            before_span_tokens,
            after_summary_tokens,
            after_total_tokens,
        ) {
            return Ok(None);
        }
        let compaction_seq = self
            .log
            .record_compaction(thread, up_to_seq, summary.clone())
            .await?;
        // Advance the Run's captured Chat-history cursors to match the
        // shortened projection: a later overflow compaction in the same Run
        // must address only the unsummarized Chat Messages that remain.
        self.log.history_cursors.drain(..summarized);
        // Promote memories committed through this compaction into the rebuilt
        // system prompt so the next Run's `history_memory_floor` matches it.
        if self.log.parts.capabilities.memory_cutoff_seq.is_some() {
            self.log.parts.capabilities.memory_cutoff_seq = compaction_seq.or(Some(up_to_seq));
        }
        // Compaction opens a fresh ToolWindow: release any frozen prompt-catalog
        // override so the rebuilt instruction reflects the live catalog.
        self.mcp.clear_window_freeze();
        // The silent turn may have written notes: the next request reads the
        // prompt rebuilt from the record.
        let system = self.refresh_instruction().await;
        let mut summary_turn = summary_message(&summary, up_to_seq, up_to_at);
        // Carry over recently used deferred MCP definitions (<= 24 KiB, MRU)
        // onto the compaction summary so the Model can keep calling
        // `call_mcp_tool` without re-searching.
        let mut recent = self
            .log
            .parts
            .runtime
            .lock()
            .ok()
            .map(|runtime| {
                runtime
                    .tool_windows
                    .recent_deferred_mcp_for(bot, chat, thread, self.log.acting)
            })
            .unwrap_or_default();
        if let Ok(state) = self.log.state().read() {
            for name in super::tool_window::collect_recent_deferred_mcp_names(
                &state,
                bot,
                chat,
                thread,
                self.log.acting,
                Some(self.log.run),
                Some(compaction_seq.unwrap_or(up_to_seq)),
            ) {
                if !recent.contains(&name) {
                    recent.push(name);
                }
            }
        }
        if let Some(carried) = super::tool_window::render_carried_mcp_definitions(
            &self.mcp,
            &recent,
            super::tool_window::COMPACTION_MCP_CARRY_MAX_BYTES,
        ) {
            super::tool_window::append_carried_mcp_definitions_to_message(
                &mut summary_turn,
                &carried,
            );
        }
        // Only when the compaction cut removed the retained turn carrying the
        // authoritative background-processes note, re-attach it onto the new
        // summary turn (`projection[0]`) so the Model retains session/agent/cwd
        // anchors without ever pushing a `LoopRole::User` turn after a
        // `LoopRole::Tool` turn.
        if !crate::run::prompt::history_has_background_processes(&messages[cut..])
            && let Some(background_processes) = Box::pin(
                crate::run::prompt::load_background_processes_for_conversation(
                    self.log.store().backend(),
                    self.log.state(),
                    bot,
                    chat,
                    thread,
                    self.log.acting,
                    group,
                ),
            )
            .await
        {
            crate::run::prompt::append_background_processes_to_message(
                &mut summary_turn,
                &background_processes,
            );
        }
        // Refresh the work-surface progress anchor on the summary turn and
        // strip any older copy from the retained tail, so the Model reads the
        // current list once instead of a stale Run-start snapshot.
        let current_progress = Box::pin(crate::run::prompt::load_current_progress_for_surface(
            self.log.store().backend(),
            self.log.state(),
            chat,
            group,
            progress_thread,
        ))
        .await;
        if let Some(current_progress) = current_progress.as_deref() {
            crate::run::prompt::append_current_progress_to_message(
                &mut summary_turn,
                current_progress,
            );
        }
        let mut projection = Vec::with_capacity(messages.len() - cut + 1);
        projection.push(summary_turn);
        for mut retained in messages[cut..].iter().cloned() {
            let stripped = crate::run::prompt::strip_current_progress_from_message(&mut retained);
            if stripped
                && retained.role == LoopRole::User
                && retained.pictures.is_empty()
                && retained.content.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            projection.push(retained);
        }
        self.task_reminder.note_compacted();

        Ok(Some(neha_loop::Compaction {
            system: Some(system),
            static_system_bytes: self.instruction.static_bytes(),
            messages: projection,
        }))
    }
}

/// Whether a built-in tool is one of the cross-container tracking writes.
fn is_cross_container_write_tool(tool: &str) -> bool {
    matches!(
        tool,
        neha_loop::tools::CREATE_TASK
            | neha_loop::tools::TASK_ATTACH
            | neha_loop::tools::TASK_SET_STATE
            | neha_loop::tools::CANVAS_EDIT
    )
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

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::model::{WebActivityRecord, WebSource};
    use neha::record::{ApprovalMode, ApprovalReason, Caution};
    use serde_json::json;

    use super::{
        DELETE_CREDENTIAL_REFUSAL, ReasoningRedactor, WebFetchGate, WebUrlSecret,
        an_unread_delivery_remains, application_summary, apply_web_activity_taint, approval,
        delivery_owes_the_user_an_answer, document_refusal, percent_decode_url, record_refusal,
        replan_refusal, retired_vault_refusal, space_served_without_approval, web_fetch_card_draft,
        web_fetch_gate, web_fetch_url_secret, with_web_activities,
    };

    /// A minimal Chat with `bot` in it.
    fn chat(id: Id, owner: Id, bot: Id) -> neha_record::state::ChatView {
        serde_json::from_value(json!({"id": id, "owner": owner, "bot": bot})).expect("a Chat view")
    }

    /// A Group with `bot` in it.
    fn group(id: Id, owner: Id, bot: Id) -> neha_record::state::GroupView {
        serde_json::from_value(json!({
            "id": id,
            "owner": owner,
            "name": "Project",
            "members": [{"member": {"kind": "bot", "id": bot}, "role": "post"}],
        }))
        .expect("a Group view")
    }

    /// A standalone Board, the container kind a Task Thread lives in.
    fn board(id: Id, owner: Id) -> neha_record::state::BoardView {
        serde_json::from_value(json!({
            "board": id,
            "owner": owner,
            "name": "Tasks",
            "claimants": [],
            "tags": [],
            "created": neha::time::Timestamp::UNIX_EPOCH.to_string(),
            "standalone": true,
        }))
        .expect("a Board view")
    }

    #[test]
    fn approval_card_summaries_name_the_app_and_foreground_step() {
        let app = neha::record::ApprovalApp {
            app_id: "com.example.notes".to_owned(),
            app_name: "Notes\nInjected".to_owned(),
            window_title: Some("Inbox".to_owned()),
            also_allow_local: false,
        };
        assert_eq!(
            application_summary(ApprovalReason::AppAccess, Some(&app)).as_deref(),
            Some("Allow Notes\\nInjected · Inbox")
        );
        assert_eq!(
            application_summary(ApprovalReason::AppForeground, Some(&app)).as_deref(),
            Some("Bring Notes\\nInjected to the front")
        );
        assert!(application_summary(ApprovalReason::Rule, Some(&app)).is_none());
    }

    #[test]
    fn approval_replanning_uses_domain_specific_refusals() {
        for reason in [
            ApprovalReason::ComputerPermission,
            ApprovalReason::AppAccess,
            ApprovalReason::AppForeground,
        ] {
            assert_eq!(
                replan_refusal(reason, reason, Some("macos"), false, "Desk Mac"),
                match reason {
                    ApprovalReason::ComputerPermission => {
                        approval::COMPUTER_PERMISSION_STILL_MISSING_MACOS
                    }
                    ApprovalReason::AppAccess => approval::APP_ACCESS_STILL_MISSING,
                    ApprovalReason::AppForeground => approval::APP_FOREGROUND_STILL_MISSING,
                    _ => unreachable!(),
                }
            );
            assert_eq!(
                replan_refusal(
                    reason,
                    ApprovalReason::Rule,
                    Some("macos"),
                    false,
                    "Desk Mac"
                ),
                if matches!(
                    reason,
                    ApprovalReason::AppAccess | ApprovalReason::AppForeground
                ) {
                    approval::APP_APPROVAL_RECONFIRM
                } else {
                    approval::COMPUTER_PERMISSION_RECONFIRM
                }
            );
        }
        assert_eq!(
            replan_refusal(
                ApprovalReason::ComputerPermission,
                ApprovalReason::ComputerPermission,
                Some("linux"),
                false,
                "Desk Linux",
            ),
            approval::COMPUTER_PERMISSION_STILL_MISSING_LINUX
        );
        assert_eq!(
            replan_refusal(
                ApprovalReason::ComputerPermission,
                ApprovalReason::ComputerPermission,
                Some("windows"),
                false,
                "IO",
            ),
            "IO is currently locked (no active interactive Windows desktop session), so desktop apps cannot be viewed or operated right now. Commands and files on IO still work. Do not ask the user to open permission settings or change the execution policy, do not send a settings action card, and do not suggest remote desktop tools. If the task can be done via shell or files, do it directly; if it is a public web page and a Hosted Computer browser is available, offer to use that instead; otherwise briefly ask the user to unlock and sign in to IO and tell you when ready."
        );
        assert_eq!(
            replan_refusal(
                ApprovalReason::ComputerPermission,
                ApprovalReason::ComputerPermission,
                Some("macos"),
                false,
                "IO",
            ),
            "The required macOS permission (Accessibility or Screen Recording) is still not granted, so the action did not run. Ask the user to enable it in macOS System Settings, then try again."
        );
        assert_eq!(
            replan_refusal(
                ApprovalReason::ComputerPermission,
                ApprovalReason::ComputerPermission,
                Some("linux"),
                false,
                "IO",
            ),
            "Desktop accessibility (AT-SPI) is still not enabled on this Linux computer, so the action did not run. Ask the user to enable AT-SPI in desktop settings (and restart the daemon if needed), then try again."
        );
        assert_eq!(
            replan_refusal(
                ApprovalReason::ComputerPermission,
                ApprovalReason::ComputerPermission,
                None,
                false,
                "IO",
            ),
            approval::COMPUTER_PERMISSION_STILL_MISSING_UNKNOWN
        );
        assert_eq!(
            replan_refusal(
                ApprovalReason::ComputerPermission,
                ApprovalReason::ComputerPermission,
                None,
                true,
                "IO",
            ),
            neha::computer::windows_desktop_locked_refusal("IO")
        );
    }

    /// One Run of `bot` acting for `owner` in `chat`, in a given origin.
    fn run_view(
        chat: Id,
        bot: Id,
        owner: Id,
        origin: neha::record::RunOrigin,
    ) -> neha_record::state::RunView {
        let mut run: neha_record::state::RunView = serde_json::from_value(json!({
            "id": Id::new(),
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": "running",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .expect("a Run view");
        run.origin = origin;
        run
    }

    /// A started `SubagentDelivery` Run in a private Chat, with the record it
    /// delivers into: the state a nudge would be asked about.
    fn delivery_state() -> (neha_record::state::State, neha_record::state::RunView) {
        let owner = Id::new();
        let bot = Id::new();
        let chat_id = Id::new();
        let mut state = neha_record::state::State::default();
        state.chats.insert(chat_id, chat(chat_id, owner, bot));
        let mut run = run_view(
            chat_id,
            bot,
            owner,
            neha::record::RunOrigin::SubagentDelivery,
        );
        run.status = neha_record::state::RunStatus::Running;
        run.started = Some(neha::seq::Seq::from_i64(2).unwrap());
        state.runs.insert(run.id, run.clone());
        (state, run)
    }

    #[test]
    fn a_chat_delivery_run_with_nothing_left_to_read_owes_the_user_an_answer() {
        let (state, run) = delivery_state();
        assert!(delivery_owes_the_user_an_answer(&state, run.id));
    }

    #[test]
    fn a_group_delivery_run_answers_its_thread_not_the_user() {
        let (mut state, run) = delivery_state();
        let owner = run.acting;
        let bot = run.bot;
        state.chats.clear();
        state.groups.insert(run.chat, group(run.chat, owner, bot));
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "a Group Thread shows the child's work itself"
        );
    }

    #[test]
    fn a_board_delivery_run_answers_its_task_thread_not_the_user() {
        let (mut state, run) = delivery_state();
        let owner = run.acting;
        state.chats.clear();
        state.boards.insert(run.chat, board(run.chat, owner));
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "a Board Task Thread shows the child's work itself"
        );
    }

    #[test]
    fn a_scheduled_delivery_run_keeps_its_quiet_end() {
        let (mut state, run) = delivery_state();
        state.runs.get_mut(&run.id).unwrap().origin_automation = Some(Id::new());
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "Automation decides for itself whether it speaks"
        );
    }

    #[test]
    fn a_delivery_run_that_presented_a_card_keeps_its_quiet_end() {
        let (mut state, run) = delivery_state();
        let mut action: neha_record::state::ActionView = serde_json::from_value(json!({
            "id": Id::new(),
            "step": 1,
            "tool": neha::tool::PRESENT_CARD,
            "arguments": {},
            "status": "succeeded",
            "output": "",
            "truncated": false,
            "omitted_bytes": 0,
            "error": null,
        }))
        .expect("an Action view");
        action.server = None;
        state.runs.get_mut(&run.id).unwrap().actions.push(action);
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "a presented Card is what the User reads instead"
        );
    }

    #[test]
    fn a_delivery_run_that_handed_off_keeps_its_quiet_end() {
        let (mut state, run) = delivery_state();
        state.handed_off_runs.insert(run.id);
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "the Bot that received the handoff answers the User"
        );
    }

    #[test]
    fn a_delivery_run_that_delegated_again_is_still_working() {
        let (mut state, run) = delivery_state();
        state.replies.insert(
            run.id,
            vec![neha::record::RunReply {
                run: run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: vec![neha::record::RecordedCall {
                    call: "spawn".to_owned(),
                    tool: neha::tool::SUBAGENT_SPAWN.to_owned(),
                    server: None,
                    model_name: None,
                    arguments: json!({}),
                    refused: None,
                }],
                usage: None,
                decision: None,
                consumed_deliveries: Vec::new(),
                web_activities: Vec::new(),
            }],
        );
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "the answer it read is an intermediate result it reports later"
        );
    }

    #[test]
    fn a_refused_or_mcp_subagent_call_does_not_suppress_the_delivery_nudge() {
        let (mut state, run) = delivery_state();
        state.replies.insert(
            run.id,
            vec![neha::record::RunReply {
                run: run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: vec![
                    neha::record::RecordedCall {
                        call: "call-refused".to_owned(),
                        tool: neha::tool::SUBAGENT_SPAWN.to_owned(),
                        server: None,
                        model_name: None,
                        arguments: json!({}),
                        refused: Some("subagents are disabled".to_owned()),
                    },
                    neha::record::RecordedCall {
                        call: "call-mcp".to_owned(),
                        tool: neha::tool::SUBAGENT_SPAWN.to_owned(),
                        server: Some(Id::new()),
                        model_name: Some("subagent_spawn".to_owned()),
                        arguments: json!({}),
                        refused: None,
                    },
                ],
                usage: None,
                decision: None,
                consumed_deliveries: Vec::new(),
                web_activities: Vec::new(),
            }],
        );
        assert!(
            delivery_owes_the_user_an_answer(&state, run.id),
            "neither a refused call nor an MCP tool with a matching name delegated a Subagent"
        );
    }

    #[test]
    fn a_delivery_run_with_a_child_still_working_waits_for_it() {
        let (mut state, run) = delivery_state();
        let mut child = run_view(
            run.chat,
            run.bot,
            run.acting,
            neha::record::RunOrigin::Subagent,
        );
        child.subagent = Some(Id::new());
        // Different anchor Message from `run` (a sibling spawned on an earlier
        // turn of the same 1:1 Chat, both with `thread_id: None`).
        assert_ne!(child.message, run.message);
        state.runs.insert(child.id, child);
        assert!(
            !delivery_owes_the_user_an_answer(&state, run.id),
            "the working child from an earlier turn will still report something the User waits for"
        );
    }

    #[test]
    fn a_finished_child_does_not_hold_the_delivery_run_open() {
        let (mut state, run) = delivery_state();
        let mut child = run_view(
            run.chat,
            run.bot,
            run.acting,
            neha::record::RunOrigin::Subagent,
        );
        child.subagent = Some(Id::new());
        child.message = run.message;
        child.status = neha_record::state::RunStatus::Running;
        state.runs.insert(child.id, child.clone());
        assert!(!delivery_owes_the_user_an_answer(&state, run.id));
        state.runs.get_mut(&child.id).unwrap().status = neha_record::state::RunStatus::Succeeded;
        assert!(
            delivery_owes_the_user_an_answer(&state, run.id),
            "a finished child is the work this Run delivers, not a wait"
        );
    }

    #[test]
    fn a_child_of_another_chat_or_acting_user_does_not_hold_the_delivery_run_open() {
        let (mut state, run) = delivery_state();
        let mut elsewhere = run_view(
            Id::new(),
            run.bot,
            run.acting,
            neha::record::RunOrigin::Subagent,
        );
        elsewhere.subagent = Some(Id::new());
        state.runs.insert(elsewhere.id, elsewhere);
        let mut other_user = run_view(
            run.chat,
            run.bot,
            Id::new(),
            neha::record::RunOrigin::Subagent,
        );
        other_user.subagent = Some(Id::new());
        state.runs.insert(other_user.id, other_user);
        assert!(
            delivery_owes_the_user_an_answer(&state, run.id),
            "another Conversation's or User's work is not this delivery's wait"
        );
    }

    #[test]
    fn an_unread_sibling_delivery_holds_the_answer_back() {
        let (_, run) = delivery_state();
        let mut read = run_view(
            run.chat,
            run.bot,
            run.acting,
            neha::record::RunOrigin::Subagent,
        );
        read.subagent = Some(Id::new());
        let mut unread = read.clone();
        unread.id = Id::new();
        assert!(
            !an_unread_delivery_remains(std::slice::from_ref(&read), &[read.id]),
            "the request read the only delivered child"
        );
        assert!(
            an_unread_delivery_remains(&[read.clone(), unread], &[read.id]),
            "a sibling the User waits on is still unread"
        );
        assert!(
            !an_unread_delivery_remains(&[], &[]),
            "no delivery leaves nothing to wait for"
        );
    }

    #[test]
    fn a_retired_delete_credential_call_is_refused_politely() {
        assert_eq!(
            retired_vault_refusal(neha_loop::tools::DELETE_CREDENTIAL),
            Some(DELETE_CREDENTIAL_REFUSAL)
        );
        assert_eq!(
            DELETE_CREDENTIAL_REFUSAL,
            "Bots cannot delete Vault credentials; ask the user to remove it in Vault settings."
        );
        assert_eq!(
            retired_vault_refusal(neha_loop::tools::LIST_CREDENTIALS),
            None
        );
        assert_eq!(retired_vault_refusal("shell"), None);
    }

    #[test]
    fn skill_save_is_a_space_operation_that_asks_no_approval() {
        assert!(space_served_without_approval(neha_loop::tools::SKILL_SAVE));
        assert!(space_served_without_approval(
            neha_loop::tools::BOT_TEMPLATE_STAGE
        ));
        assert!(space_served_without_approval(
            neha_loop::tools::PRESENT_CARD
        ));
        assert!(!space_served_without_approval(neha_loop::tools::SHELL));
        assert!(!space_served_without_approval(neha_loop::tools::SKILL));
        assert!(!space_served_without_approval("mcp__server__skill_save"));
    }

    #[test]
    fn document_tools_refuse_a_non_vision_model_and_an_ssh_computer() {
        let arguments = json!({"input": "报告.docx"});
        assert_eq!(
            document_refusal(neha::tool::DOCUMENT_RENDER, &arguments, false, false).as_deref(),
            Some(
                "cannot render \"报告.docx\": the current Model does not accept images; skip visual rendering and verify structure with Python instead."
            )
        );
        assert_eq!(
            document_refusal(neha::tool::DOCUMENT_RENDER, &arguments, true, false),
            None
        );
        assert_eq!(
            document_refusal(neha::tool::DOCUMENT_CONVERT, &arguments, false, false),
            None
        );
        assert!(
            document_refusal(neha::tool::DOCUMENT_CONVERT, &arguments, true, true)
                .is_some_and(|refusal| refusal.contains("unavailable on an SSH Computer"))
        );
        assert_eq!(
            document_refusal(neha_loop::tools::SHELL, &arguments, false, true),
            None
        );
    }

    #[test]
    fn a_reply_with_web_activity_taints_both_levels_before_its_calls_ask() {
        let activity = WebActivityRecord::search(
            vec!["news".to_owned()],
            vec![WebSource::new("Source", "https://example.com/a", None)],
        );
        let (mut tainted, mut external) = (false, false);
        apply_web_activity_taint(&mut tainted, &mut external, std::slice::from_ref(&activity));
        assert!(tainted, "the aggregate level sees outside content");
        assert!(external, "the external level sees open-web content");

        // An ordinary reply keeps a clean Run clean.
        let (mut tainted, mut external) = (false, false);
        apply_web_activity_taint(&mut tainted, &mut external, &[]);
        assert!(!tainted);
        assert!(!external);
    }

    #[test]
    fn web_activities_are_written_only_when_the_reply_or_step_has_some() {
        let activity = WebActivityRecord::fetch("https://example.com/page", Vec::new());
        let mut ordinary = json!({"step": 1});
        with_web_activities(&mut ordinary, &[]);
        assert!(
            ordinary.get("web_activities").is_none(),
            "an ordinary step keeps its exact earlier shape"
        );

        let mut recorded = json!({"step": 1});
        with_web_activities(&mut recorded, std::slice::from_ref(&activity));
        assert_eq!(
            serde_json::from_value::<Vec<WebActivityRecord>>(recorded["web_activities"].clone())
                .unwrap(),
            vec![activity]
        );
    }

    #[test]
    fn the_web_fetch_gate_allows_only_clean_or_grounded_reads_without_asking() {
        use ApprovalMode::{Auto, NeverAsk, Standard};

        assert_eq!(
            web_fetch_gate(Standard, false, false),
            WebFetchGate::Allow,
            "a clean Run reads a validated URL directly"
        );
        assert_eq!(
            web_fetch_gate(Standard, true, false),
            WebFetchGate::Card,
            "a tainted Run asks once for an ungrounded host"
        );
        assert_eq!(
            web_fetch_gate(Auto, true, false),
            WebFetchGate::Review,
            "Auto review judges the ungrounded host"
        );
        assert_eq!(
            web_fetch_gate(NeverAsk, true, true),
            WebFetchGate::Allow,
            "Minimal prompts skips only the owner's watched solo work"
        );
        assert_eq!(
            web_fetch_gate(NeverAsk, true, false),
            WebFetchGate::Card,
            "a shared container or unattended Run still asks"
        );
    }

    #[test]
    fn a_web_fetch_card_shares_data_and_never_lasts() {
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let draft = web_fetch_card_draft(
            bot,
            computer,
            chat,
            "https://news.example/story?q=rust",
            Some("the reviewer asked".to_owned()),
            false,
            false,
        );

        assert_eq!(draft.tool, neha::tool::WEB_FETCH);
        assert_eq!(draft.reason, ApprovalReason::Review);
        assert_eq!(draft.cautions, vec![Caution::SharesData]);
        assert!(
            draft
                .cautions
                .iter()
                .all(|caution| *caution != Caution::NotUndoable),
            "a read is not an irreversible write"
        );
        assert_eq!(
            draft.lasting_scope, None,
            "an Always allow for web_fetch would disable the gate"
        );
        assert_eq!(draft.lasting_scope_display, None);
        assert!(
            draft.summary.contains("https://news.example/story?q=rust"),
            "{}",
            draft.summary
        );
        assert_eq!(draft.review_reason.as_deref(), Some("the reviewer asked"));
        assert!(!draft.review_unavailable);
        assert_eq!(
            (draft.bot, draft.computer, draft.chat),
            (bot, computer, chat)
        );
    }

    struct FakeSecretRedactor {
        secret: &'static str,
        unavailable: bool,
    }

    impl ReasoningRedactor for FakeSecretRedactor {
        fn row(
            &self,
            _capture: neha_loop::model::ReasoningCapture,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<neha_record::store::ReasoningRow, neha_loop::LoopError>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Err(neha_loop::LoopError::Record(
                    "a web fetch test records no reasoning".to_owned(),
                ))
            })
        }

        fn review_texts<'a>(
            &'a self,
            texts: Vec<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>
        {
            let secret = self.secret;
            let unavailable = self.unavailable;
            Box::pin(async move {
                if unavailable {
                    return None;
                }
                Some(
                    texts
                        .into_iter()
                        .map(|text| text.replace(secret, "[redacted]"))
                        .collect(),
                )
            })
        }

        fn scrub_summary<'a>(
            &'a self,
            _text: &'a str,
            _limit: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>
        {
            Box::pin(async { None })
        }
    }

    #[tokio::test]
    async fn a_web_fetch_url_with_a_plain_or_percent_encoded_secret_is_found() {
        let redactor = FakeSecretRedactor {
            secret: "s3cret-value",
            unavailable: false,
        };
        assert_eq!(
            web_fetch_url_secret(Some(&redactor), "https://example.com/page").await,
            WebUrlSecret::Clean
        );
        assert_eq!(
            web_fetch_url_secret(Some(&redactor), "https://example.com/?token=s3cret-value").await,
            WebUrlSecret::Found,
            "a plain secret in the URL is refused"
        );
        assert_eq!(
            web_fetch_url_secret(Some(&redactor), "https://example.com/?token=s3cret%2Dvalue")
                .await,
            WebUrlSecret::Found,
            "a percent-encoded secret is refused after decoding"
        );
        assert_eq!(percent_decode_url("s3cret%2Dvalue%20x"), "s3cret-value x");
        assert_eq!(percent_decode_url("a%zz%"), "a%zz%");
        // A Space that cannot name every Vault value fails closed.
        let unavailable = FakeSecretRedactor {
            secret: "s3cret-value",
            unavailable: true,
        };
        assert_eq!(
            web_fetch_url_secret(Some(&unavailable), "https://example.com/page").await,
            WebUrlSecret::Unverified
        );
        // A recorder without a redactor has no Vault to compare against.
        assert_eq!(
            web_fetch_url_secret(None, "https://example.com/page").await,
            WebUrlSecret::Clean
        );
    }

    #[tokio::test]
    async fn a_recorded_refusal_is_scrubbed_before_it_reaches_run_reply() {
        let redactor = FakeSecretRedactor {
            secret: "sk-live-secret-99999",
            unavailable: false,
        };
        assert_eq!(
            record_refusal(
                Some(&redactor),
                Some("widget HTML repeats id sk-live-secret-99999"),
            )
            .await
            .as_deref(),
            Some("widget HTML repeats id [redacted]")
        );
        assert_eq!(record_refusal(Some(&redactor), None).await, None);
        assert_eq!(
            record_refusal(None, Some("subagents are disabled"))
                .await
                .as_deref(),
            Some("subagents are disabled")
        );
        let unavailable = FakeSecretRedactor {
            secret: "sk-live-secret-99999",
            unavailable: true,
        };
        let withheld = record_refusal(Some(&unavailable), Some("leaked sk-live-secret-99999"))
            .await
            .expect("a withheld refusal stays non-null so replay still treats the call as refused");
        assert!(!withheld.contains("sk-live-secret-99999"));
        assert!(withheld.contains("withheld"));
    }
}
