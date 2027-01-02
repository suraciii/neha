//! Run taint rules: which Runs have read untrusted text.
//!
//! These rules are pure State/StoreReader logic used by Auto review, run
//! completion, and replay tests.
//!
//! Two levels answer different questions. The aggregate `tainted` flag says a
//! Run read text it did not write, own Computer reads included; it keeps
//! driving durable Space writes (memory, Automation, Space MCP, Space
//! management, Note flush) and Subagent inheritance. The `external` flag says
//! the Run read content from outside the Space's own machines: a Space MCP
//! answer, an open-web read, a Library Page, an `externalRead` script, an SSH
//! Computer, a transfer from an SSH source, a Watcher or ProcessEvent input,
//! or a Subagent that did. A Run's own Hosted or Local Computers in one Space
//! never make each other external. External taint guides Auto review, and the
//! Standard protection of Automations and routine Space management, never a
//! hard card on allowed Local work.

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::Value;

use crate::state::{ActionView, ColdAccess, ColdStore, RunView, StateCollections as _};
use crate::store::read::{
    ConversationUserRunsQuery, HistoryRequest, HistorySnapshot, SubagentQuery,
};
use crate::store::{ProjectedStore, StoreError, StoreReader};

/// Returns the command identifier a Watcher trigger Run records for one fire.
///
/// The trigger Run is queued with the command derived from its quiet check
/// Run, so the Run's own `command` is the durable proof that its trigger text
/// carries command output. Nothing is read from another row or from the
/// prompt.
#[must_use]
pub fn watcher_trigger_command(work: Id, at: Timestamp) -> Id {
    command_for_check(crate::state::automation::automation_check_run_id(work, at))
}

fn command_for_check(check: Id) -> Id {
    Id::from_deterministic(0, &[b"automation-check-work", check.as_uuid().as_bytes()])
}

/// Returns whether one built-in tool reads the Run's own Computer.
///
/// A shell, a managed process session, a file read, a skill's script, a
/// screen, an application observation, or a document render, conversion, or
/// recalculation carries text or pixels the machine produced from a file the
/// Run did not write. It still counts as the aggregate taint that durable
/// Space writes respect, but it is never external: reading one's own machine
/// does not make a later action on that same machine suspicious.
#[must_use]
pub fn own_computer_read(tool: &str) -> bool {
    tool == neha::tool::SHELL
        || tool == neha::tool::PROCESS_START
        || tool == neha::tool::PROCESS_READ
        || tool == neha::tool::PROCESS_STOP
        || tool == neha::tool::READ_FILE
        || tool == neha::tool::RUN_SKILL_SCRIPT
        // The document tools read a document on the machine: a rendered page
        // is untrusted text exactly like a file read.
        || neha::tool::is_document(tool)
        // Screen predicates include the Hosted browser tools; those read the
        // open web and are external wherever they run.
        || (neha::tool::is_screen(tool) && !neha::tool::is_browser(tool))
}

/// Returns whether a script's installed metadata declares `externalRead`.
///
/// A skill script reading outside mail or another external source must taint
/// the Run at both levels even though it runs as an own-Computer action.
#[must_use]
pub fn skill_script_external_read(
    state: &crate::state::State,
    skill: Option<Id>,
    script: Option<&str>,
    script_sha256: Option<&str>,
) -> bool {
    if skill.is_none() && script.is_none() {
        return false;
    }
    let (Some(skill), Some(script)) = (skill, script) else {
        return true;
    };
    let Some(view) = state.skills.iter().find(|view| view.id == skill) else {
        // The Skill left the record after the action ran. Its metadata is no
        // longer available, so history cannot prove the script was not an
        // external read: fail closed.
        return true;
    };
    if let Some(sha256) = script_sha256
        && let Some(record) = view
            .script_safety_history
            .get(&crate::state::skills::script_safety_key(script, sha256))
    {
        return record.external_read;
    }
    let Some(candidate) = view
        .scripts
        .iter()
        .find(|candidate| candidate.name == script)
    else {
        return true;
    };
    match script_sha256 {
        Some(sha256) if candidate.sha256 == sha256 => candidate.external_read,
        Some(_) => {
            // The installed script changed after this action; the current
            // declaration describes different bytes, so it cannot clear the
            // recorded read. Fail closed.
            true
        }
        None => {
            // A record written without the digest cannot be checked against
            // the installed declaration: treat the historical read as external.
            true
        }
    }
}

/// Returns whether one built-in tool reads the open web.
///
/// The browser tools drive a Hosted Computer's visible browser, and every
/// answer they return is page text the Computer never produced. An open-web
/// read is external wherever the Computer is.
#[must_use]
pub fn is_external_web_tool(tool: &str) -> bool {
    neha::tool::is_browser(tool) || neha::tool::is_web_tool(tool)
}

/// Returns whether one finished action's result is external to the Space's
/// own machines.
///
/// A Space MCP answer crosses from the Space side, so it is external. A
/// Computer MCP answer is the machine's own tool when its source is a Space
/// Hosted or Local Computer; an SSH host or an unnamed source fails closed to
/// external. An open-web read is external. A shell, file, process, skill
/// script, or screen read belongs to the machine it actually ran on: Hosted
/// and Local Computers are the Space's own machines and never make a read
/// external, while an SSH host or an unknown source fails closed to external.
#[must_use]
pub fn external_read_taints(
    state: &crate::state::State,
    tool: &str,
    server: Option<Id>,
    computer: Option<Id>,
    home: Option<Id>,
) -> bool {
    external_read_taints_in(state, tool, server, computer, home)
}

#[must_use]
pub(crate) fn external_read_taints_in<S: crate::state::StateAccess>(
    state: &S,
    tool: &str,
    server: Option<Id>,
    computer: Option<Id>,
    home: Option<Id>,
) -> bool {
    let is_space_owned = |computer: Option<Id>| {
        computer.is_some_and(|id| {
            state
                .computer(&id)
                .is_some_and(|view| matches!(view.kind.as_str(), "hosted" | "local"))
        })
    };
    if let Some(server) = server {
        if !neha::computer::is_computer_mcp_server(server) {
            return true;
        }
        return !is_space_owned(computer);
    }
    if is_external_web_tool(tool) {
        return true;
    }
    if own_computer_read(tool) {
        return !is_space_owned(computer.or(home));
    }
    false
}

/// Returns whether one finished action's result may carry untrusted text.
///
/// This is the aggregate level: it covers both the Run's own Computer reads
/// and external content. A server's tool answer, a shell command, a file
/// read, a skill's script, and a screen or app observation all carry text the
/// Run did not write. Plan and memory answers, questions, and a Space listing
/// are the Run's own state and never taint it. A `space_read_context` Page
/// read is external text too, but it is decided by its arguments and outcome
/// through [`reads_library_page`].
///
/// A Computer-local MCP server is the machine's own tool, like its shell or
/// screen, while its source is a Space Hosted or Local Computer. Its answer
/// is aggregate taint (untrusted text for durable Space writes and Subagent
/// inheritance) even when it is not external. Every other MCP server's answer
/// is external too.
#[must_use]
pub fn action_taints(
    state: &crate::state::State,
    tool: &str,
    server: Option<Id>,
    computer: Option<Id>,
    home: Option<Id>,
) -> bool {
    external_read_taints(state, tool, server, computer, home)
        || own_computer_read(tool)
        || server.is_some()
}

/// Returns whether one `space_read_context` call names a Library Page.
///
/// The tool answers either a Task Thread (Space-internal Messages) or a
/// Library Page body written outside this Run. `page` is the one argument
/// that selects the external body; the caller also requires the Action to
/// have succeeded, because a refused or missing Page answers an error and
/// carries no body.
pub fn reads_library_page(tool: &str, arguments: &Value) -> bool {
    tool == neha::tool::SPACE_READ_CONTEXT
        && arguments
            .get("page")
            .and_then(Value::as_str)
            .is_some_and(|page| !page.is_empty())
}

/// Returns whether the resolved source of a `transfer_file` action is external.
///
/// A transfer runs on both ends, and its content belongs to the source
/// machine. A Space Hosted or Local source is one of the Space's own machines
/// and never taints the Run externally; an SSH source, an unresolvable name,
/// or a missing record fails closed to external. A card records the source it
/// approved, and that identity outranks a name: a Computer renamed after the
/// copy could otherwise make it look local. Only a copy no card recorded falls
/// back to the `from_computer` argument; an absent name means the Run's Home
/// Computer.
#[must_use]
pub fn transfer_source_external_with_recorded(
    state: &crate::state::State,
    recorded: Option<Option<Id>>,
    named: Option<&str>,
    home: Option<Id>,
) -> bool {
    let source = match recorded {
        Some(Some(source)) => source,
        Some(None) => return true,
        None => {
            let named = named.map(str::trim).filter(|name| !name.is_empty());
            match named {
                None => match home {
                    Some(home) => home,
                    None => return true,
                },
                Some(named) => {
                    if let Ok(id) = named.parse::<Id>() {
                        id
                    } else {
                        let mut matches = state
                            .computers
                            .values()
                            .filter(|computer| computer.name.eq_ignore_ascii_case(named))
                            .map(|computer| computer.id);
                        let Some(first) = matches.next() else {
                            return true;
                        };
                        if matches.next().is_some() {
                            return true;
                        }
                        first
                    }
                }
            }
        }
    };
    !state
        .computers
        .get(&source)
        .is_some_and(|computer| matches!(computer.kind.as_str(), "hosted" | "local"))
}

/// Returns whether the source of one `transfer_file` action is external, from
/// the recorded card source or the `from_computer` name.
#[must_use]
pub fn transfer_source_external(
    state: &crate::state::State,
    _action: Id,
    named: Option<&str>,
    home: Option<Id>,
) -> bool {
    transfer_source_external_with_recorded(state, None, named, home)
}

/// Encodes both taint levels into the one integer a projected Run row keeps.
///
/// The `runs.tainted` column predates the external level, and no schema
/// change is needed to carry it: the column is already a nullable integer.
/// Values 0 and 1 are a row written before this version; they carry the
/// aggregate flag only, and a reader treats their external level as unknown
/// (fail closed to external). New rows use `4 + tainted + 2 * external`: 4 is
/// clean on both levels, 5 aggregate-only (own Computer read), 6 external
/// only, and 7 both. A NULL keeps both levels unknown.
#[must_use]
pub fn encode_projection(tainted: Option<bool>, external: Option<bool>) -> Option<i64> {
    match (tainted, external) {
        (None, None) => None,
        (Some(tainted), Some(external)) => Some(4 + i64::from(tainted) + 2 * i64::from(external)),
        // An aggregate-only record predates the external field: keep the old
        // encoding so its external level stays unknown.
        (Some(tainted), None) => Some(i64::from(tainted)),
        // An external answer without an aggregate one cannot prove the Run
        // clean, so it records both.
        (None, Some(external)) => Some(5 + 2 * i64::from(external)),
    }
}

/// Decodes the projected taint column into `(aggregate, external)`.
///
/// A legacy value or a missing value leaves the external level unknown, which
/// fails closed to external exactly as a missing `RunFinished.external_taint`
/// does.
#[must_use]
pub fn decode_projection(value: Option<i64>) -> (Option<bool>, Option<bool>) {
    match value {
        None => (None, None),
        Some(0) => (Some(false), None),
        Some(1) => (Some(true), None),
        Some(value) if (4..=7).contains(&value) => (Some(value & 1 == 1), Some(value & 2 == 2)),
        Some(_) => (None, None),
    }
}

/// The two taint levels one Run carries.
///
/// `tainted` is the aggregate flag that durable Space writes respect; it
/// covers reads of the Run's own Computer as well as external content.
/// `external` covers content from outside the Space's own Hosted and Local
/// Computers: a Space MCP answer, an open-web read, a Library Page, an
/// `externalRead` script, an SSH Computer, a Watcher or ProcessEvent input,
/// or a Subagent or delivery that read such content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunTaint {
    /// Read any untrusted text, own Computer included.
    pub tainted: bool,
    /// Read content outside the Space's own machines.
    pub external: bool,
}

/// Maximum number of prior terminal Runs whose tool traces are replayed into
/// a new Run of the same Bot Conversation.
pub const PRIOR_RUN_TRACE_LIMIT: usize = 4;

/// Maximum number of prior terminal Runs read before filtering for traces.
const PRIOR_RUN_TRACE_QUERY_LIMIT: usize = 8;

/// Maximum number of prior Actions replayed across all prior Runs.
pub const MAX_PRIOR_ACTIONS: usize = 256;

/// Maximum characters of one prior Action's result replayed into context.
pub const MAX_PRIOR_ACTION_OUTPUT_CHARS: usize = 4_000;

/// Character budget for one prior Action's arguments replayed into context.
/// Larger arguments keep valid JSON and point at the Record; escaping the
/// preview may put the serialized result slightly over this budget.
pub const MAX_PRIOR_ACTION_ARGUMENTS_CHARS: usize = 1_000;

/// Maximum rendered characters across all prior tool traces in one prompt.
/// Individual limits still apply; this bounds their total cost.
pub const MAX_PRIOR_TRACE_CHARS: usize = 32_000;

/// Factual warning attached to a prior Action whose result is unknown.
pub const PRIOR_UNKNOWN_ACTION_NOTE: &str =
    "This action's result is unknown. Inspect the current state before retrying it.";

/// One prior terminal Run of the same Bot Conversation, with its projected
/// Actions and results. The final Bot reply is already a Message in the Chat
/// history; this carries the tool work that happened before that reply.
#[derive(Clone, Debug)]
pub struct PriorRunToolTrace {
    /// The prior terminal Run with its bounded projected Actions.
    pub run: RunView,
}

/// Loads bounded tool traces of prior terminal Runs in the same Bot
/// Conversation (same Chat or Thread), shared across Acting Users.
///
/// This loader is fail-closed: a missing Thread for a Group, a missing Run, or
/// an unreadable prior Run contributes nothing.
pub async fn load_prior_tool_traces(
    store: &dyn crate::store::RecordBackend,
    snapshot: &HistorySnapshot,
) -> Vec<PriorRunToolTrace> {
    load_tool_traces(&store.reader(), snapshot, false)
        .await
        .unwrap_or_default()
}

/// Loads bounded tool traces of terminal Runs in the same Bot Conversation,
/// including the snapshot's own Run when it is terminal.
///
/// A post-run background compaction uses this so its summary covers the same
/// terminal Runs the next prompt would otherwise replay, rather than dropping
/// the traces of Runs whose replies the summary replaces.
pub async fn load_post_run_tool_traces(
    store: &dyn crate::store::RecordBackend,
    snapshot: &HistorySnapshot,
) -> Vec<PriorRunToolTrace> {
    load_tool_traces(&store.reader(), snapshot, true)
        .await
        .unwrap_or_default()
}

/// Whether a Run belongs to the Automation lineage (an Automation itself or a
/// Schedule-derived child), whose prompt never inherits prior conversation
/// tool traces.
fn automation_lineage(run: &RunView) -> bool {
    run.origin == neha::record::RunOrigin::Automation
        || run.origin_automation.is_some()
        || run.automation.is_some()
}

/// Loads bounded prior tool traces from an already-open record reader.
///
/// This is the single authority for which prior Runs replay into one
/// Conversation, including the automation lineage gate, the compaction
/// boundary, the Action/character budgets, and the newest-Runs cap. The
/// taint cold path calls it directly so it shares exactly the same selection
/// and trimming as the prompt.
pub(crate) async fn load_tool_traces(
    reader: &StoreReader,
    snapshot: &HistorySnapshot,
    include_current: bool,
) -> Result<Vec<PriorRunToolTrace>, StoreError> {
    let Some(current_run) = snapshot.run(snapshot.run) else {
        return Ok(Vec::new());
    };
    if current_run.subagent.is_some() || (!include_current && automation_lineage(current_run)) {
        return Ok(Vec::new());
    }
    let thread = current_run.thread_id.or_else(|| {
        snapshot
            .message(current_run.message)
            .and_then(|message| message.thread_id)
    });
    if snapshot.group && thread.is_none() {
        return Ok(Vec::new());
    }
    let compaction_cutoff = snapshot
        .compactions
        .iter()
        .find(|view| {
            view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < snapshot.cutoff
        })
        .map_or(Seq::ZERO, |view| view.up_to_seq);
    let batch = reader
        .conversation_user_trace_runs(ConversationUserRunsQuery {
            chat: snapshot.chat,
            bot: snapshot.bot,
            thread,
            acting: None,
            before_seq: snapshot.cutoff,
            limit: PRIOR_RUN_TRACE_QUERY_LIMIT,
            include_handoff_origins: true,
        })
        .await?;
    let candidates: Vec<_> = batch
        .runs
        .into_iter()
        .filter(|item| {
            item.run.subagent.is_none()
                && (include_current || item.run.id != current_run.id)
                && item.run.thread_id == thread
                && item.run.status.is_terminal()
                && !item.run.quiet
                && matches!(
                    item.run.origin,
                    neha::record::RunOrigin::User
                        | neha::record::RunOrigin::BoardTask
                        | neha::record::RunOrigin::ProcessEvent
                        | neha::record::RunOrigin::SubagentDelivery
                )
                && trace_anchor_for_run(&item.run, snapshot) > compaction_cutoff
        })
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let candidate_ids: Vec<Id> = candidates.iter().map(|item| item.run.id).collect();
    let batch = reader.run_traces(&candidate_ids, MAX_PRIOR_ACTIONS).await?;
    let mut details: std::collections::HashMap<Id, RunView> = batch
        .runs
        .into_iter()
        .map(|detail| (detail.run.id, detail.run))
        .collect();
    let mut traces = Vec::new();
    for item in candidates {
        // The global Action cap means no Run needs more than its newest
        // `MAX_PRIOR_ACTIONS` actions loaded; the read stays bounded even for
        // a Run with a very large action record.
        let Some(run) = details.remove(&item.run.id) else {
            continue;
        };
        if run.actions.is_empty() {
            continue;
        }
        traces.push(PriorRunToolTrace { run });
        if traces.len() >= PRIOR_RUN_TRACE_LIMIT {
            break;
        }
    }
    traces.sort_by_key(|trace| trace.run.seq);
    Ok(trim_prior_tool_traces(traces))
}

/// Returns the visible Chat cursor that anchors one terminal Run's tool
/// trace for compaction: its reply Message when it has one, otherwise when
/// it finished. A summary covers the Run exactly when this cursor is at or
/// below the summary boundary.
pub fn prior_trace_anchor_seq(trace: &PriorRunToolTrace, snapshot: &HistorySnapshot) -> Seq {
    trace_anchor_for_run(&trace.run, snapshot)
}

fn trace_anchor_for_run(run: &RunView, snapshot: &HistorySnapshot) -> Seq {
    run.reply
        .and_then(|reply| snapshot.message(reply))
        .map_or_else(|| run.usage_seq.max(run.seq), |message| message.seq)
}

/// Keeps the most recent bounded Actions across the selected prior Runs,
/// respecting both the Action count and the total rendered-character budget.
pub fn trim_prior_tool_traces(traces: Vec<PriorRunToolTrace>) -> Vec<PriorRunToolTrace> {
    let mut remaining_actions = MAX_PRIOR_ACTIONS;
    let mut remaining_chars = MAX_PRIOR_TRACE_CHARS;
    let mut kept_any = false;
    let mut kept_traces = Vec::new();
    for mut trace in traces.into_iter().rev() {
        if remaining_actions == 0 {
            break;
        }
        let mut kept_actions = Vec::new();
        for action in trace.run.actions.iter().rev() {
            if kept_actions.len() >= remaining_actions {
                break;
            }
            let cost = prior_action_char_cost(action);
            if kept_any && cost > remaining_chars {
                break;
            }
            remaining_chars = remaining_chars.saturating_sub(cost);
            kept_any = true;
            kept_actions.push(action.clone());
        }
        kept_actions.reverse();
        remaining_actions -= kept_actions.len();
        if !kept_actions.is_empty() {
            trace.run.actions = kept_actions;
            kept_traces.push(trace);
        }
    }
    kept_traces.reverse();
    kept_traces
}

/// The rendered-character cost of one replayed Action, including its call and
/// result wrappers.
fn prior_action_char_cost(action: &ActionView) -> usize {
    bounded_prior_arguments(action).chars().count()
        + prior_action_result_text(action).chars().count()
        + 64
}

/// The arguments text one prior Action contributes. Oversized arguments keep
/// valid JSON and point the Model at the complete Record entry.
pub fn bounded_prior_arguments(action: &ActionView) -> String {
    let serialized = serde_json::to_string(&action.arguments).unwrap_or_else(|_| "null".to_owned());
    if serialized.chars().count() <= MAX_PRIOR_ACTION_ARGUMENTS_CHARS {
        return serialized;
    }
    let preview: String = serialized
        .chars()
        .take(MAX_PRIOR_ACTION_ARGUMENTS_CHARS.saturating_sub(80))
        .collect();
    serde_json::json!({
        "_note": "arguments clipped; the full call remains in the Record",
        "preview": preview,
    })
    .to_string()
}

/// The text the Model reads for one finished action.
///
/// The same rule the loop uses when it records a result: a successful action
/// yields its output, and a failed one yields its reason with any extra output
/// after it.
pub fn action_result_text(action: &ActionView) -> String {
    match action.status {
        neha::record::ActionStatus::Succeeded => action.output.clone(),
        neha::record::ActionStatus::Failed
        | neha::record::ActionStatus::TimedOut
        | neha::record::ActionStatus::Unknown => {
            let reason = action
                .error
                .clone()
                .unwrap_or_else(|| "the action failed".to_owned());
            if action.output.trim() == reason.trim() {
                reason
            } else {
                format!("{reason}\n{}", action.output)
            }
        }
    }
}

/// The result text one prior Action contributes to the next Run's history.
pub fn prior_action_result_text(action: &ActionView) -> String {
    let mut text = action_result_text(action);
    if action.status == neha::record::ActionStatus::Unknown {
        text.push_str("\n\n");
        text.push_str(PRIOR_UNKNOWN_ACTION_NOTE);
    }
    clip_prior_action_output(text)
}

/// Clips one prior tool result while pointing to the complete Record entry.
fn clip_prior_action_output(text: String) -> String {
    if text.chars().count() <= MAX_PRIOR_ACTION_OUTPUT_CHARS {
        return text;
    }
    let mut clipped: String = text.chars().take(MAX_PRIOR_ACTION_OUTPUT_CHARS).collect();
    clipped.push_str("\n[... prior action output clipped; the full result remains in the Record]");
    clipped
}

/// Derives the two-level taint inherited from replayed prior tool traces,
/// fail-closed: only an explicit `Some(false)` proves a level clean.
pub fn prior_trace_taint(traces: &[PriorRunToolTrace]) -> RunTaint {
    let mut taint = RunTaint::default();
    for trace in traces {
        if trace.run.tainted != Some(false) {
            taint.tainted = true;
        }
        if trace.run.external_taint != Some(false) {
            taint.external = true;
        }
    }
    taint
}

/// Raises an active Run's Hot taint projection to the levels inherited from
/// replayed prior tool traces and records that prior-trace inheritance has
/// been resolved for the Run (including a clean result). Levels only rise,
/// never fall, and the Run's end persists them through the Recorder.
pub fn inherit_run_taint(state: crate::state::StateRef<'_>, run: Id, inherited: RunTaint) {
    record_prior_trace_taint(state, run, inherited);
}

/// Writes a resolved prior-trace taint result into Hot state: raises the
/// levels it taints and marks the Run's prior-trace inheritance resolved so
/// later scans do not cold-read the record again.
fn record_prior_trace_taint(state: crate::state::StateRef<'_>, run: Id, inherited: RunTaint) {
    let Ok(mut guard) = state.write() else {
        return;
    };
    let Some(view) = guard.runs.get_mut(&run) else {
        return;
    };
    if inherited.tainted {
        view.tainted = Some(true);
    }
    if inherited.external {
        view.external_taint = Some(true);
    }
    guard.insert_prior_trace_taint_resolved(run);
}

/// The prior turns one Subagent continuation reads in its private history.
struct SubagentTurns {
    chat: Id,
    bot: Id,
    acting: Id,
    subagent: Id,
    /// The current Run's queue cursor; an earlier turn has a smaller one.
    before: neha::seq::Seq,
    /// Every earlier turn Hot still holds, with its durable flag. The record
    /// must return each of these ids too: a query that misses one cannot be
    /// trusted to enumerate the turns that left Hot.
    hot: std::collections::HashMap<Id, Option<bool>>,
}

/// A `transfer_file` action whose recorded approval left Hot `State` and must
/// be checked against `approvals` for its recorded `transfer_from`.
struct ColdTransferCheck {
    run: Id,
    action: Id,
    fallback_outside: bool,
}

/// The prior conversation tool traces whose inherited taint the record must
/// resolve for one active Run.
struct PriorTraceCheck {
    request: HistoryRequest,
    /// Only compactions committed at or before this cursor predate the Run;
    /// a compaction this Run itself committed must not hide the traces it
    /// already inherited.
    started: Seq,
}

/// The evidence a Hot scan could not decide and the record must answer.
struct ColdTaint {
    /// Consumed deliveries: a Run that is missing or is not `Some(false)`
    /// taints.
    flags: Vec<Id>,
    /// Prior turns of one Subagent, enumerated from the record.
    turns: Option<SubagentTurns>,
    /// `transfer_file` actions whose approval card left Hot state.
    transfers: Vec<ColdTransferCheck>,
    /// Prior conversation tool traces for an active Run whose inherited taint
    /// has not been resolved yet.
    prior_traces: Option<PriorTraceCheck>,
    /// Space-owned (Hosted or Local) Computers, for deciding whether a cold
    /// recorded `transfer_from` source identifies one of them.
    space_computers: std::collections::HashSet<Id>,
}

/// What a taint scan decided from Hot state alone.
enum TaintScan {
    /// The recorded evidence already decides the answer.
    Known(bool),
    /// Part of the evidence left Hot; the record decides it.
    Cold(Box<ColdTaint>),
}

/// Which taint level one scan answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    /// The aggregate flag: own Computer reads and external content.
    Tainted,
    /// The external flag: content from outside the Space's own machines.
    External,
}

impl Axis {
    /// The durable flag this level records on a finished Run.
    fn recorded(self, run: &RunView) -> Option<bool> {
        match self {
            Self::Tainted => run.tainted,
            Self::External => run.external_taint,
        }
    }

    /// The durable flag a cold Subagent history row carries.
    fn recorded_subagent(self, run: &crate::store::read::SubagentRun) -> Option<bool> {
        match self {
            Self::Tainted => run.tainted,
            Self::External => run.external_taint,
        }
    }

    /// Whether one finished action taints this level.
    fn action_taints(
        self,
        state: &crate::state::State,
        action: &ActionView,
        home: Option<Id>,
    ) -> bool {
        let external_script = skill_script_external_read(
            state,
            action.skill,
            action.script.as_deref(),
            action.script_sha256.as_deref(),
        );
        match self {
            Self::Tainted => {
                external_script
                    || action_taints(state, &action.tool, action.server, action.computer, home)
            }
            Self::External => {
                external_script
                    || external_read_taints(
                        state,
                        &action.tool,
                        action.server,
                        action.computer,
                        home,
                    )
            }
        }
    }

    /// The durable flag one recorded `subagent_list` detail answer carries.
    fn detail_taint(self, answer: &str) -> Option<bool> {
        match self {
            Self::Tainted => subagent_detail_taint(answer),
            Self::External => subagent_detail_external_taint(answer),
        }
    }
}

/// Returns whether a Run begins with untrusted text already read.
///
/// A Run is tainted only by untrusted text: a finished Action that read a
/// server, shell, file, skill script, screen, app, or Library Page; a
/// Watcher trigger whose command output reaches the Run; a Subagent's
/// delivery or detail read that carried a tainted child, or a continuation
/// turn that reads an earlier tainted turn's text; and the end of a Run that
/// already recorded its answer. Space-internal Messages, Group history,
/// Canvas, and a Task Thread read are a trusted circle and never taint it. A
/// Run missing from Hot or an unreadable record fails closed to tainted, so a
/// restart cannot launder a tainted Run.
pub async fn run_tainted(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: Id,
) -> bool {
    run_taint_axis(store, state, run, Axis::Tainted).await
}

/// Returns whether a Run read content outside the Space's own machines.
///
/// The external level guides Auto review and the Standard Automation and
/// routine Space management gates. A record whose end predates the external
/// field fails closed to external, exactly as a missing aggregate flag fails
/// closed to tainted.
pub async fn run_external_tainted(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: Id,
) -> bool {
    run_taint_axis(store, state, run, Axis::External).await
}

/// Returns whether a Run read content outside the Space's own machines,
/// reading cold evidence through a `StoreReader`.
pub async fn run_external_tainted_reader(
    reader: &StoreReader,
    state: crate::state::StateRef<'_>,
    run: Id,
) -> bool {
    run_taint_axis_reader(reader, state, run, Axis::External).await
}

/// Returns both taint levels of one Run, rebuilding them from the record.
pub async fn run_taint(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: Id,
) -> RunTaint {
    let tainted = run_taint_axis(store, state, run, Axis::Tainted).await;
    let external = run_taint_axis(store, state, run, Axis::External).await;
    RunTaint { tainted, external }
}

/// Returns whether a replayed [`crate::state::State`] marks one Run tainted.
///
/// A replay has no Hot projection around it, so this reads the same rule with
/// a record reader for any evidence that is not resident.
pub async fn run_tainted_with(reader: &StoreReader, state: &crate::state::State, run: Id) -> bool {
    run_taint_with_axis(reader, state, run, Axis::Tainted).await
}

/// Returns whether a replayed projection marks one Run external-tainted.
pub async fn run_external_tainted_with(
    reader: &StoreReader,
    state: &crate::state::State,
    run: Id,
) -> bool {
    run_taint_with_axis(reader, state, run, Axis::External).await
}

/// Returns both taint levels of one Run in a replayed projection.
pub async fn run_taint_with(
    reader: &StoreReader,
    state: &crate::state::State,
    run: Id,
) -> RunTaint {
    let tainted = run_taint_with_axis(reader, state, run, Axis::Tainted).await;
    let external = run_taint_with_axis(reader, state, run, Axis::External).await;
    RunTaint { tainted, external }
}

/// Returns whether one Run in a Hot-only [`crate::state::State`] is tainted.
///
/// Unit tests replay raw events without a store. Evidence that left Hot fails
/// closed, the same answer an unreadable record gives.
pub fn run_tainted_hot(state: &crate::state::State, run: Id) -> bool {
    run_taint_hot_axis(state, run, Axis::Tainted)
}

/// Returns whether one Run in a Hot-only State is external-tainted.
pub fn run_external_tainted_hot(state: &crate::state::State, run: Id) -> bool {
    run_taint_hot_axis(state, run, Axis::External)
}

/// Returns whether one Run is tainted, reading a terminal Run that left Hot
/// state from the cold snapshot.
pub fn run_tainted_hot_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    run: Id,
) -> bool {
    run_taint_hot_axis_with_cold(state, cold, run, Axis::Tainted)
}

/// Returns whether one Run is external-tainted, reading a terminal Run that
/// left Hot state from the cold snapshot.
pub fn run_external_tainted_hot_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    run: Id,
) -> bool {
    run_taint_hot_axis_with_cold(state, cold, run, Axis::External)
}

/// Returns both taint levels when Hot state alone decides them, or `None` for
/// either level still needing the record.
pub fn run_taint_hot(state: &crate::state::State, run: Id) -> Option<RunTaint> {
    run_taint_hot_with_cold(state, &ColdStore::complete(), run)
}

/// Returns both taint levels when Hot state and the cold terminal snapshot
/// alone decide them, or `None` for either level still needing the record.
pub fn run_taint_hot_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    run: Id,
) -> Option<RunTaint> {
    let view = state
        .runs
        .get(&run)
        .or_else(|| cold.terminal_run_value(&run))?;
    let tainted = known_flag_with_cold(state, cold, view, Axis::Tainted)?;
    let external = known_flag_with_cold(state, cold, view, Axis::External)?;
    Some(RunTaint { tainted, external })
}

fn run_taint_hot_axis(state: &crate::state::State, run: Id, axis: Axis) -> bool {
    run_taint_hot_axis_with_cold(state, &ColdStore::complete(), run, axis)
}

fn run_taint_hot_axis_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    run: Id,
    axis: Axis,
) -> bool {
    let view = state
        .runs
        .get(&run)
        .or_else(|| cold.terminal_run_value(&run));
    match view.map(|view| scan_hot_taint_axis_with_cold(state, cold, view, axis)) {
        Some(TaintScan::Known(tainted)) => tainted,
        Some(TaintScan::Cold(_)) | None => true,
    }
}

/// Returns one Run's aggregate taint when Hot state alone decides it, or
/// `None` when cold record evidence is still needed.
///
/// Synchronous cancellation paths (such as `RunStop`) persist this value on
/// `RunFinished` so a cleanly stopped parent does not later fail closed as
/// tainted for its surviving Subagent, while a tainted parent stays durably
/// marked tainted after eviction.
pub fn known_run_tainted(state: &crate::state::State, run: &RunView) -> Option<bool> {
    known_flag(state, run, Axis::Tainted)
}

/// Returns one Run's external taint when Hot state alone decides it.
///
/// A stopped Run persists this beside its aggregate flag so a Subagent it
/// left behind is not handed an unknown external flag it would fail closed on.
pub fn known_run_external_tainted(state: &crate::state::State, run: &RunView) -> Option<bool> {
    known_flag(state, run, Axis::External)
}

/// Returns both taint levels when Hot state alone decides them.
pub fn known_run_taint(state: &crate::state::State, run: &RunView) -> Option<RunTaint> {
    Some(RunTaint {
        tainted: known_flag(state, run, Axis::Tainted)?,
        external: known_flag(state, run, Axis::External)?,
    })
}

fn known_flag(state: &crate::state::State, run: &RunView, axis: Axis) -> Option<bool> {
    known_flag_with_cold(state, &ColdStore::complete(), run, axis)
}

fn known_flag_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    run: &RunView,
    axis: Axis,
) -> Option<bool> {
    match scan_hot_taint_axis_with_cold(state, cold, run, axis) {
        TaintScan::Known(tainted) => Some(tainted),
        TaintScan::Cold(_) => None,
    }
}

/// Reads the recorded evidence for one Run at one taint level.
fn scan_hot_taint_axis(state: &crate::state::State, run: &RunView, axis: Axis) -> TaintScan {
    scan_hot_taint_axis_with_cold(state, &ColdStore::complete(), run, axis)
}

fn scan_hot_taint_axis_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    run: &RunView,
    axis: Axis,
) -> TaintScan {
    scan_hot_taint_inner(state, cold, run, axis, true)
}

/// Evaluates whether a Subagent's parent Run is already tainted in Hot state,
/// or returns the evicted Run ids whose durable taint flags the record must
/// resolve.
pub fn parent_hot_taint(state: &crate::state::State, parent: Id) -> (bool, Vec<Id>) {
    parent_hot_axis(state, parent, Axis::Tainted)
}

/// Evaluates whether a Subagent's parent Run is already external-tainted in
/// Hot state, or the evicted Run ids whose external flags the record resolves.
pub fn parent_hot_external_taint(state: &crate::state::State, parent: Id) -> (bool, Vec<Id>) {
    parent_hot_axis(state, parent, Axis::External)
}

/// Evaluates whether a Subagent's parent Run is tainted, reading a terminal
/// parent that left Hot state from the cold snapshot.
pub fn parent_hot_taint_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    parent: Id,
) -> (bool, Vec<Id>) {
    parent_hot_axis_with_cold(state, cold, parent, Axis::Tainted)
}

/// Evaluates whether a Subagent's parent Run is external-tainted, reading a
/// terminal parent that left Hot state from the cold snapshot.
pub fn parent_hot_external_taint_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    parent: Id,
) -> (bool, Vec<Id>) {
    parent_hot_axis_with_cold(state, cold, parent, Axis::External)
}

fn parent_hot_axis(state: &crate::state::State, parent: Id, axis: Axis) -> (bool, Vec<Id>) {
    parent_hot_axis_with_cold(state, &ColdStore::complete(), parent, axis)
}

fn parent_hot_axis_with_cold<C: ColdAccess>(
    state: &crate::state::State,
    cold: &C,
    parent: Id,
    axis: Axis,
) -> (bool, Vec<Id>) {
    let Some(view) = state
        .runs
        .get(&parent)
        .or_else(|| cold.terminal_run_value(&parent))
    else {
        return (false, vec![parent]);
    };
    match scan_hot_taint_inner(state, cold, view, axis, false) {
        TaintScan::Known(tainted) => (tainted, Vec::new()),
        TaintScan::Cold(cold) => {
            let cold = *cold;
            (
                cold.turns.is_some() || !cold.transfers.is_empty() || cold.prior_traces.is_some(),
                cold.flags,
            )
        }
    }
}

/// Reads the recorded evidence for one Run at one taint level, optionally
/// inheriting the taint of a Subagent's parent Run.
fn scan_hot_taint_inner<C: ColdAccess>(
    state: &crate::state::State,
    cold_store: &C,
    run: &RunView,
    axis: Axis,
    follow_parent: bool,
) -> TaintScan {
    // A caller may hold a Run view cloned before the live projection was
    // raised with inherited replay taint; the Hot entry for the same Run is
    // authoritative for that level.
    let hot = state.runs.get(&run.id);
    if axis.recorded(run) == Some(true) || hot.is_some_and(|hot| axis.recorded(hot) == Some(true)) {
        return TaintScan::Known(true);
    }
    let mut tainted = false;
    let mut cold = ColdTaint {
        flags: Vec::new(),
        turns: None,
        transfers: Vec::new(),
        prior_traces: None,
        space_computers: std::collections::HashSet::new(),
    };
    // A Watcher trigger Run's own persisted command marks it: the fire derives
    // that command from the quiet check it ran. No other row and no prompt
    // text is read, so a projection gap cannot make a Watcher Run look like a
    // Schedule Run.
    if watcher_trigger(run) {
        tainted = true;
    }
    // A process wake reads a terminal snapshot or process output the Bot did
    // not write, so it is always aggregate-tainted (like own-Computer reads).
    // At the external axis, only an explicitly tainted wake (`Some(true)`) or
    // this Run's own external reads taint it; history without the field
    // (`None`) is not a taint source.
    if run.origin == neha::record::RunOrigin::ProcessEvent {
        match axis {
            Axis::Tainted => tainted = true,
            Axis::External => {
                if run.external_taint == Some(true) {
                    tainted = true;
                }
            }
        }
    }
    // A Subagent continuation turn reads the private history the earlier turns
    // left: its input, their answers, and their placeholders. A tainted earlier
    // turn therefore taints the continuation even when it calls no tool.
    // Likewise, a Subagent's delegated prompt (`subagent_spawn` or
    // `subagent_send`) comes from its parent Run, so a tainted parent taints
    // the child before it runs any tool of its own.
    if let Some(subagent) = run.subagent {
        if follow_parent && let Some(parent_id) = run.subagent_parent {
            let (parent_tainted, parent_cold) =
                parent_hot_axis_with_cold(state, cold_store, parent_id, axis);
            if parent_tainted {
                tainted = true;
            }
            cold.flags.extend(parent_cold);
        }
        let mut hot = std::collections::HashMap::new();
        for prior in state
            .runs
            .values()
            .chain(cold_store.terminal_runs())
            .filter(|other| {
                other.subagent == Some(subagent)
                    && other.chat == run.chat
                    && other.bot == run.bot
                    && other.acting == run.acting
                    && other.seq < run.seq
                    && (other.input.is_some()
                        || other.result.is_some()
                        || other.status.is_terminal())
            })
        {
            let flag = axis.recorded(prior);
            hot.insert(prior.id, flag);
            if flag != Some(false) {
                tainted = true;
            }
        }
        cold.turns = Some(SubagentTurns {
            chat: run.chat,
            bot: run.bot,
            acting: run.acting,
            subagent,
            before: run.seq,
            hot,
        });
    }
    let home = state
        .bots
        .get(&run.bot)
        .map(|bot| run.computer.unwrap_or(bot.computer));
    for action in run.actions.iter().filter(|action| action.finished) {
        if axis.action_taints(state, action, home)
            || (action.status == neha::record::ActionStatus::Succeeded
                && reads_library_page(&action.tool, &action.arguments))
        {
            tainted = true;
            continue;
        }
        if action.tool == "transfer_file" {
            let named = action
                .arguments
                .get("from_computer")
                .and_then(Value::as_str);
            if cold.space_computers.is_empty() {
                cold.space_computers = state
                    .computers
                    .values()
                    .filter(|computer| matches!(computer.kind.as_str(), "hosted" | "local"))
                    .map(|computer| computer.id)
                    .collect();
            }
            cold.transfers.push(ColdTransferCheck {
                run: run.id,
                action: action.id,
                fallback_outside: transfer_source_external_with_recorded(state, None, named, home),
            });
        }
    }
    for reply in state.run_replies(run.id) {
        // A vendor-native web search or page read returns page content the
        // Space never produced, whatever tool calls the same reply carries.
        // The reply marks the Run before any of its actions asks approval, so
        // the flag is read here even before the step completes.
        if !reply.web_activities.is_empty() {
            tainted = true;
        }
        // A detail read answers with the child's output or error. A plain list
        // and a definite "no such Subagent" refusal carry no external text; a
        // detail answer whose durable flag is missing fails closed.
        for call in &reply.calls {
            if call.server.is_none()
                && call.tool == neha::tool::SUBAGENT_LIST
                && call
                    .arguments
                    .get("subagent")
                    .is_some_and(|subagent| !subagent.is_null())
            {
                // `None` is an unanswered call and `Some(None)` an answer that
                // is not a detail (a list or a definite refusal): neither
                // carries external text. A detail read carries its child's
                // durable flag, and a detail answer written before the flag
                // existed parses as tainted.
                if matches!(
                    state
                        .subagent_answers
                        .get(&(run.id, reply.step, call.call.clone()))
                        .map(|answer| axis.detail_taint(answer)),
                    Some(Some(true))
                ) {
                    tainted = true;
                }
            }
        }
        // A reply that read a delivery read text this Run did not write when
        // that child's durable flag is not clean. The reply keeps the child
        // ids, so the taint survives the child leaving Hot.
        for child in &reply.consumed_deliveries {
            match state
                .runs
                .get(child)
                .or_else(|| cold_store.terminal_run_value(child))
            {
                Some(view) if axis.recorded(view) != Some(false) => tainted = true,
                Some(_) => {}
                None => cold.flags.push(*child),
            }
        }
    }
    // A finished step keeps its web activity after a finished Run releases
    // its reply history, so the same evidence must taint the Run from there.
    if run.steps.iter().any(|step| !step.web_activities.is_empty()) {
        tainted = true;
    }
    if tainted {
        return TaintScan::Known(true);
    }
    // An ended Run persists the answer its recorder reached. A record whose
    // end carries no value predates the field and fails closed: a restart must
    // never launder a Run it cannot prove clean. An active Run whose recorded
    // starting flag is `Some(false)` (such as a clean ProcessEvent wake) must
    // still fall through to check any cold evidence it accumulated while live.
    if run.status.is_terminal() {
        if run.origin == neha::record::RunOrigin::ProcessEvent && axis == Axis::External {
            return TaintScan::Known(false);
        }
        return TaintScan::Known(axis.recorded(run).unwrap_or(true));
    }
    if prior_trace_eligible(run) && !state.prior_trace_taint_resolved_contains(&run.id) {
        cold.prior_traces = Some(PriorTraceCheck {
            request: HistoryRequest::for_run(run, state),
            started: run.started.unwrap_or(run.seq),
        });
    }
    if cold.flags.is_empty()
        && cold.turns.is_none()
        && cold.transfers.is_empty()
        && cold.prior_traces.is_none()
    {
        TaintScan::Known(false)
    } else {
        TaintScan::Cold(Box::new(cold))
    }
}

/// Whether a Run can inherit taint from replayed prior conversation tool
/// traces: Subagents use their private history, and the Automation lineage
/// never reads prior conversation traces into its prompt.
fn prior_trace_eligible(run: &RunView) -> bool {
    run.subagent.is_none() && !automation_lineage(run)
}

/// Returns whether one Run's own record proves a Watcher trigger.
pub fn watcher_trigger(run: &RunView) -> bool {
    if run.quiet || run.origin != neha::record::RunOrigin::Automation {
        return false;
    }
    let (Some(work), Some(at)) = (run.automation, run.automation_scheduled_at) else {
        return false;
    };

    run.command == crate::state::taint::watcher_trigger_command(work, at)
}

/// Returns whether any evicted Run in `ids` cannot prove itself clean.
///
/// A missing row, an unreadable record, or a legacy Run with `tainted == None`
/// fails closed to tainted.
pub async fn cold_flags_tainted(reader: &StoreReader, ids: &[Id]) -> bool {
    cold_flags_tainted_axis(reader, ids, Axis::Tainted).await
}

/// Returns whether any evicted Run in `ids` cannot prove itself clean at the
/// external level: a missing row, an unreadable record, or a legacy Run with
/// `external_taint == None` fails closed to external.
pub async fn cold_flags_external_tainted(reader: &StoreReader, ids: &[Id]) -> bool {
    cold_flags_tainted_axis(reader, ids, Axis::External).await
}

async fn cold_flags_tainted_axis(reader: &StoreReader, ids: &[Id], axis: Axis) -> bool {
    if ids.is_empty() {
        return false;
    }
    let Ok(batch) = reader.runs_by_ids(ids).await else {
        return true;
    };
    let mut flags = std::collections::HashMap::new();
    for snapshot in batch.runs {
        flags.insert(snapshot.run.id, axis.recorded(&snapshot.run));
    }
    ids.iter()
        .any(|run| flags.get(run).copied().flatten() != Some(false))
}

async fn run_taint_axis(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: Id,
    axis: Axis,
) -> bool {
    run_taint_axis_reader(&store.record().reader(), state, run, axis).await
}

async fn run_taint_axis_reader(
    reader: &StoreReader,
    state: crate::state::StateRef<'_>,
    run: Id,
    axis: Axis,
) -> bool {
    let scan = match state.read() {
        Ok(state) => state
            .runs
            .get(&run)
            .map(|view| scan_hot_taint_axis(&state, view, axis)),
        Err(_) => None,
    };
    let resolved = resolve_scan(reader, scan, axis).await;
    if let Some(prior) = resolved.prior_trace_taint {
        record_prior_trace_taint(state, run, prior);
    }
    resolved.tainted
}

async fn run_taint_with_axis(
    reader: &StoreReader,
    state: &crate::state::State,
    run: Id,
    axis: Axis,
) -> bool {
    let scan = state
        .runs
        .get(&run)
        .map(|view| scan_hot_taint_axis(state, view, axis));
    resolve_scan(reader, scan, axis).await.tainted
}

/// What one async resolution decided, and the prior-trace taint it derived
/// (when that evidence was present) so a live State can cache the answer.
struct ResolvedScan {
    tainted: bool,
    prior_trace_taint: Option<RunTaint>,
}

/// Resolves the evidence a Hot scan could not decide.
async fn resolve_scan(reader: &StoreReader, scan: Option<TaintScan>, axis: Axis) -> ResolvedScan {
    let Some(scan) = scan else {
        return ResolvedScan {
            tainted: true,
            prior_trace_taint: None,
        };
    };
    let TaintScan::Cold(cold) = scan else {
        let TaintScan::Known(tainted) = scan else {
            unreachable!("a scan is known or cold")
        };
        return ResolvedScan {
            tainted,
            prior_trace_taint: None,
        };
    };
    let cold = *cold;
    let mut resolved_prior = None;
    if let Some(check) = cold.prior_traces {
        let PriorTraceCheck { request, started } = check;
        let Ok(mut snapshot) = reader.history_snapshot(request).await else {
            return ResolvedScan {
                tainted: true,
                prior_trace_taint: None,
            };
        };
        // A compaction this Run committed after it started already absorbed
        // the prior traces into its summary; it must not hide the traces the
        // Run inherited before that compaction when a restart re-derives the
        // taint from the record.
        snapshot.compactions.retain(|view| view.seq <= started);
        let Ok(traces) = load_tool_traces(reader, &snapshot, false).await else {
            return ResolvedScan {
                tainted: true,
                prior_trace_taint: None,
            };
        };
        let taint = prior_trace_taint(&traces);
        let tainted = match axis {
            Axis::Tainted => taint.tainted,
            Axis::External => taint.external,
        };
        resolved_prior = Some(taint);
        if tainted {
            return ResolvedScan {
                tainted: true,
                prior_trace_taint: resolved_prior,
            };
        }
    }
    // A child, parent, or earlier turn the record no longer names cannot prove
    // itself clean, so an unreadable or missing row fails closed.
    if cold_flags_tainted_axis(reader, &cold.flags, axis).await {
        return ResolvedScan {
            tainted: true,
            prior_trace_taint: resolved_prior,
        };
    }
    if let Some(turns) = cold.turns {
        let query = SubagentQuery {
            chat: Some(turns.chat),
            bot: Some(turns.bot),
            acting: Some(turns.acting),
            subagent: Some(turns.subagent),
            thread: None,
            limit: None,
            active_only: false,
        };
        let Ok(batch) = reader.subagent_runs(query).await else {
            return ResolvedScan {
                tainted: true,
                prior_trace_taint: resolved_prior,
            };
        };
        let returned: std::collections::HashSet<Id> = batch
            .runs
            .iter()
            .filter(|prior| prior.seq < turns.before)
            .map(|prior| prior.id)
            .collect();
        // Every earlier turn Hot knows must come back. A query that silently
        // misses a row cannot be trusted to know the turns that left Hot, so
        // an incomplete answer fails closed rather than reading the missing
        // evidence as clean.
        if turns.hot.keys().any(|known| !returned.contains(known)) {
            return ResolvedScan {
                tainted: true,
                prior_trace_taint: resolved_prior,
            };
        }
        for prior in batch.runs.iter().filter(|prior| prior.seq < turns.before) {
            let flag = turns
                .hot
                .get(&prior.id)
                .copied()
                .flatten()
                .or_else(|| axis.recorded_subagent(prior));
            if flag != Some(false) {
                return ResolvedScan {
                    tainted: true,
                    prior_trace_taint: resolved_prior,
                };
            }
        }
    }
    if !cold.transfers.is_empty() {
        let mut by_run: std::collections::HashMap<Id, Vec<&ColdTransferCheck>> =
            std::collections::HashMap::new();
        for check in &cold.transfers {
            by_run.entry(check.run).or_default().push(check);
        }
        for (run_id, checks) in by_run {
            let Ok(approvals) = reader.approvals_for_run(run_id).await else {
                return ResolvedScan {
                    tainted: true,
                    prior_trace_taint: resolved_prior,
                };
            };
            for check in checks {
                let outside = if let Some(approval) = approvals
                    .iter()
                    .find(|approval| approval.action == check.action)
                {
                    match approval.transfer_from {
                        Some(source) => !cold.space_computers.contains(&source),
                        None => true,
                    }
                } else {
                    check.fallback_outside
                };
                if outside {
                    return ResolvedScan {
                        tainted: true,
                        prior_trace_taint: resolved_prior,
                    };
                }
            }
        }
    }
    ResolvedScan {
        tainted: false,
        prior_trace_taint: resolved_prior,
    }
}

/// Returns the durable taint flag one recorded `subagent_list` detail answer
/// carries, or `None` when the answer is not a detail read.
///
/// A detail read answers with the Subagent's output or error; a plain list has
/// no `subagent` and `output` pair, and a definite "no such Subagent" answer is
/// plain text, so both stay clean. A detail answer written before the flag
/// existed fails closed to tainted.
pub fn subagent_detail_taint(answer: &str) -> Option<bool> {
    let value = serde_json::from_str::<Value>(answer).ok()?;
    value.get("subagent")?;
    value.get("output")?;

    Some(
        value
            .get("tainted")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    )
}

/// Returns the durable external taint flag one recorded `subagent_list` detail
/// answer carries, or `None` when the answer is not a detail read.
///
/// A detail read answers with the Subagent's output or error. An answer
/// written before the external field existed fails closed to external, so a
/// restart cannot launder content from outside the Computer.
pub fn subagent_detail_external_taint(answer: &str) -> Option<bool> {
    let value = serde_json::from_str::<Value>(answer).ok()?;
    value.get("subagent")?;
    value.get("output")?;

    Some(
        value
            .get("external_taint")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    )
}

#[cfg(test)]
mod tests {
    use super::{Axis, decode_projection, encode_projection};
    use crate::state::{ActionView, ComputerView, SkillView, State};
    use neha::id::Id;
    use neha::seq::Seq;

    fn space_state(home: Id, kind: &str) -> State {
        let mut state = State::default();
        state.computers.insert(
            home,
            ComputerView {
                id: home,
                owner: Id::new(),
                kind: kind.to_owned(),
                online: true,
                working_dir: String::new(),
                name: "Home".to_owned(),
                sharing: neha::record::ComputerSharing::Shared,
                space: false,
                screen_geometry: None,
                paired: None,
                screen: false,
                supports_local_viewing: false,
                supports_local_control: false,
                screen_viewers: None,
                app_control: false,
                permissions: Vec::new(),
                mcp_servers: None,
                mcp_error: None,
                asleep: false,
                starting: false,
                queued: None,
                start_failed: None,
                restoring: None,
                awake_since: None,
                draining_reason: None,
                supports_grants: true,
                supports_full_access: true,
                supports_cwd: true,
                execution_policy: None,
                app_grants: Vec::new(),
                require_foreground_consent: None,
                update_policy: None,
                path_style: neha::folder::PathStyle::Posix,
                sandboxed: None,
                home_bots: Vec::new(),
                granted_bots: Vec::new(),
                ssh: None,
                ssh_status: None,
                update_status: None,
                update_target_version: None,
                update_target_build_id: None,
                update_capability: None,
                missing_capabilities: None,
                update_progress: None,
                max_background_processes: None,
                max_background_processes_pinned: None,
                desktop_auto_install: None,
                desktop_power: None,
            },
        );
        state
    }

    #[test]
    fn a_script_declared_external_read_taints_externally_on_its_home_computer() {
        let home = Id::new();
        let skill = Id::new();
        let script = "mail-read.sh";
        let sha256 = "a".repeat(64);
        let action: ActionView = serde_json::from_value(serde_json::json!({
            "id": Id::new(),
            "step": 1,
            "tool": "run_skill_script",
            "arguments": {},
            "computer": home,
            "skill": skill,
            "script": script,
            "script_sha256": sha256,
            "status": "succeeded",
            "output": "mail body",
            "truncated": false,
            "omitted_bytes": 0,
        }))
        .expect("an action view");
        let mut state = space_state(home, "hosted");
        state.skills.push(SkillView {
            id: skill,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: "email".to_owned(),
            description: "Mail".to_owned(),
            body: "Mail".to_owned(),
            scripts: vec![neha::record::SkillScript {
                name: script.to_owned(),
                sha256: sha256.clone(),
                external_read: false,
                always_ask: false,
                read_only: false,
                outgoing_draft: None,
            }],
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: Id::new(),
            plugin: None,
            seq: Seq::ZERO,
        });
        assert!(
            !Axis::External.action_taints(&state, &action, Some(home)),
            "an ordinary own-Computer script is not external on its Home"
        );
        assert!(
            Axis::Tainted.action_taints(&state, &action, Some(home)),
            "a skill script answer is still untrusted text"
        );
        state.skills[0].scripts[0].external_read = true;
        assert!(
            Axis::External.action_taints(&state, &action, Some(home)),
            "a declared external-read script is external even on its Home"
        );
        assert!(Axis::Tainted.action_taints(&state, &action, Some(home)));
    }

    #[test]
    fn a_document_tool_read_taints_the_run_but_never_externally() {
        let home = Id::new();
        let state = space_state(home, "hosted");
        for tool in neha::tool::DOCUMENT_NAMES {
            assert!(
                super::own_computer_read(tool),
                "{tool} reads a document on the Run's own Computer"
            );
            let action: ActionView = serde_json::from_value(serde_json::json!({
                "id": Id::new(),
                "step": 1,
                "tool": tool,
                "arguments": {"path": "report.docx"},
                "computer": home,
                "status": "succeeded",
                "output": "rendered 2 pages",
                "truncated": false,
                "omitted_bytes": 0,
            }))
            .expect("an action view");
            assert!(
                Axis::Tainted.action_taints(&state, &action, Some(home)),
                "a {tool} answer carries document text the Run did not write"
            );
            assert!(
                !Axis::External.action_taints(&state, &action, Some(home)),
                "a {tool} read on the Home Computer is never external"
            );
        }
    }

    #[test]
    fn historical_external_read_metadata_cannot_be_washed_by_updating_or_deleting_the_skill() {
        let home = Id::new();
        let skill = Id::new();
        let script = "mail-read.sh";
        let sha256 = "a".repeat(64);
        let action: ActionView = serde_json::from_value(serde_json::json!({
            "id": Id::new(),
            "step": 1,
            "tool": "run_skill_script",
            "arguments": {},
            "computer": home,
            "skill": skill,
            "script": script,
            "script_sha256": sha256,
            "status": "succeeded",
            "output": "mail body",
            "truncated": false,
            "omitted_bytes": 0,
        }))
        .expect("an action view");
        let mut state = space_state(home, "hosted");
        state.skills.push(SkillView {
            id: skill,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: "email".to_owned(),
            description: "Mail".to_owned(),
            body: "Mail".to_owned(),
            scripts: vec![neha::record::SkillScript {
                name: script.to_owned(),
                sha256,
                external_read: true,
                always_ask: false,
                read_only: false,
                outgoing_draft: None,
            }],
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: Id::new(),
            plugin: None,
            seq: Seq::ZERO,
        });
        assert!(Axis::External.action_taints(&state, &action, Some(home)));

        // A metadata-only update with the same script digest keeps the
        // stronger declaration instead of washing the historical read.
        let existing = state.skills[0].scripts.clone();
        let mut updated = existing.clone();
        updated[0].external_read = false;
        neha::record::preserve_script_safety_metadata(&existing, &mut updated);
        state.skills[0].scripts = updated;
        assert!(state.skills[0].scripts[0].external_read);
        assert!(Axis::External.action_taints(&state, &action, Some(home)));

        // A plugin update replaces the installed script with new bytes that no
        // longer declare externalRead. The old action's digest no longer
        // matches, so history cannot be cleared by the newer declaration.
        state.skills[0].scripts[0].sha256 = "b".repeat(64);
        state.skills[0].scripts[0].external_read = false;
        assert!(Axis::External.action_taints(&state, &action, Some(home)));

        // Removing the Skill entirely leaves no historical metadata: fail
        // closed as an external read.
        state.skills.clear();
        assert!(Axis::External.action_taints(&state, &action, Some(home)));
    }

    #[test]
    fn the_projection_codec_keeps_legacy_rows_fail_closed_and_round_trips_new_ones() {
        // A missing value, an old clean end, and an old tainted end carry no
        // external answer: the external level stays unknown and fails closed.
        assert_eq!(decode_projection(None), (None, None));
        assert_eq!(decode_projection(Some(0)), (Some(false), None));
        assert_eq!(decode_projection(Some(1)), (Some(true), None));
        // The new encoding carries both levels.
        assert_eq!(decode_projection(Some(4)), (Some(false), Some(false)));
        assert_eq!(decode_projection(Some(5)), (Some(true), Some(false)));
        assert_eq!(decode_projection(Some(6)), (Some(false), Some(true)));
        assert_eq!(decode_projection(Some(7)), (Some(true), Some(true)));
        // A value outside either encoding proves nothing and fails closed.
        assert_eq!(decode_projection(Some(2)), (None, None));
        assert_eq!(decode_projection(Some(3)), (None, None));
        assert_eq!(decode_projection(Some(8)), (None, None));

        for (tainted, external, code) in [
            (false, false, 4),
            (true, false, 5),
            (false, true, 6),
            (true, true, 7),
        ] {
            let encoded = encode_projection(Some(tainted), Some(external));
            assert_eq!(encoded, Some(code));
            assert_eq!(decode_projection(encoded), (Some(tainted), Some(external)));
        }
        // An aggregate-only answer keeps the legacy encoding, so its external
        // level stays unknown instead of being read as clean.
        assert_eq!(encode_projection(Some(false), None), Some(0));
        assert_eq!(encode_projection(Some(true), None), Some(1));
        assert_eq!(
            decode_projection(encode_projection(Some(true), None)),
            (Some(true), None)
        );
        // An external answer without an aggregate one records the aggregate
        // as tainted: it cannot prove the Run clean.
        assert_eq!(encode_projection(None, Some(false)), Some(5));
        assert_eq!(
            decode_projection(encode_projection(None, Some(true))),
            (Some(true), Some(true))
        );
        assert_eq!(encode_projection(None, None), None);
    }

    #[test]
    fn process_event_taint_keeps_aggregate_taint_while_clean_wakes_start_external_clean() {
        let owner = Id::new();
        let bot = Id::new();
        let home = Id::new();
        let chat = Id::new();
        let mut state = space_state(home, "local");
        let make_wake = |external_taint: Option<bool>| crate::state::RunView {
            queued_at: None,
            id: Id::new(),
            chat,
            bot,
            acting: owner,
            command: Id::new(),
            settles_command: false,
            allow_silent: true,
            origin: neha::record::RunOrigin::ProcessEvent,
            origin_attended: external_taint == Some(false),
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            locale: None,
            message: Id::new(),
            thread_id: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: Some("[background process p1]\nended".to_owned()),
            result: None,
            delivered: false,
            tainted: (external_taint == Some(true)).then_some(true),
            external_taint,
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(2).unwrap()),
            started_at: None,
            finished_at: None,
            status: crate::state::RunStatus::Running,
            budget_deadline: None,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            cwd_configured: false,
            once_grant: None,
            once_read_grant: None,
            computer: Some(home),
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        };

        // Clean space-owned wake: aggregate tainted, external clean.
        let clean = make_wake(Some(false));
        let clean_id = clean.id;
        state.runs.insert(clean_id, clean);
        state.prior_trace_taint_resolved.insert(clean_id);
        assert!(super::run_tainted_hot(&state, clean_id));
        assert!(!super::run_external_tainted_hot(&state, clean_id));

        // A later external read (web_fetch) inside the clean wake flips external taint on.
        let mut action: ActionView = serde_json::from_value(serde_json::json!({
            "id": Id::new(),
            "step": 1,
            "tool": neha::tool::WEB_FETCH,
            "arguments": {"url": "https://example.com"},
            "status": "succeeded",
            "output": "hello",
            "truncated": false,
            "omitted_bytes": 0,
        }))
        .expect("an action view");
        action.finished = true;
        state.runs.get_mut(&clean_id).unwrap().actions.push(action);
        assert!(super::run_external_tainted_hot(&state, clean_id));

        // An explicitly tainted wake stays external.
        let tainted = make_wake(Some(true));
        let tainted_id = tainted.id;
        state.runs.insert(tainted_id, tainted);
        state.prior_trace_taint_resolved.insert(tainted_id);
        assert!(super::run_tainted_hot(&state, tainted_id));
        assert!(super::run_external_tainted_hot(&state, tainted_id));

        // A legacy (`None`) wake is not a cross-process taint source on its
        // own, active or terminal; only its own external reads could taint it.
        let legacy = make_wake(None);
        let legacy_id = legacy.id;
        state.runs.insert(legacy_id, legacy);
        state.prior_trace_taint_resolved.insert(legacy_id);
        assert!(super::run_tainted_hot(&state, legacy_id));
        assert!(!super::run_external_tainted_hot(&state, legacy_id));
        state.runs.get_mut(&legacy_id).unwrap().status = crate::state::RunStatus::Succeeded;
        assert!(!super::run_external_tainted_hot(&state, legacy_id));
    }

    #[test]
    fn active_clean_process_event_does_not_short_circuit_cold_taint_checks() {
        let owner = Id::new();
        let bot = Id::new();
        let home = Id::new();
        let chat = Id::new();
        let mut state = space_state(home, "local");
        let make_active_clean_wake = || crate::state::RunView {
            queued_at: None,
            id: Id::new(),
            chat,
            bot,
            acting: owner,
            command: Id::new(),
            settles_command: false,
            allow_silent: true,
            origin: neha::record::RunOrigin::ProcessEvent,
            origin_attended: true,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            locale: None,
            message: Id::new(),
            thread_id: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: Some("[background process p1]\nended".to_owned()),
            result: None,
            delivered: false,
            tainted: None,
            external_taint: Some(false),
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(2).unwrap()),
            started_at: None,
            finished_at: None,
            status: crate::state::RunStatus::Running,
            budget_deadline: None,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            cwd_configured: false,
            once_grant: None,
            once_read_grant: None,
            computer: Some(home),
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        };

        // Case 1: active clean ProcessEvent with a finished `transfer_file`
        // action whose approval may live in cold SQL must return `Cold`, not
        // short-circuit to `Known(false)`.
        let mut transfer_wake = make_active_clean_wake();
        let transfer_wake_id = transfer_wake.id;
        let mut transfer: ActionView = serde_json::from_value(serde_json::json!({
            "id": Id::new(),
            "step": 1,
            "tool": "transfer_file",
            "arguments": {"from_computer": "other", "from_path": "/a", "to_path": "/b"},
            "status": "succeeded",
            "output": "copied",
            "truncated": false,
            "omitted_bytes": 0,
        }))
        .expect("a transfer_file action view");
        transfer.finished = true;
        transfer_wake.actions.push(transfer);
        state.runs.insert(transfer_wake_id, transfer_wake);
        assert!(
            matches!(
                super::scan_hot_taint_axis(
                    &state,
                    &state.runs[&transfer_wake_id],
                    Axis::External
                ),
                super::TaintScan::Cold(ref cold) if !cold.transfers.is_empty()
            ),
            "active clean ProcessEvent with transfer_file must require cold check"
        );
        assert_eq!(
            super::known_run_external_tainted(&state, &state.runs[&transfer_wake_id]),
            None
        );
        assert!(super::run_external_tainted_hot(&state, transfer_wake_id));

        // Case 2: active clean ProcessEvent that consumed an evicted Subagent
        // delivery must return `Cold` with that child id and fail closed in Hot.
        let delivery_wake = make_active_clean_wake();
        let delivery_wake_id = delivery_wake.id;
        let evicted_child = Id::new();
        state.runs.insert(delivery_wake_id, delivery_wake);
        state.replies.insert(
            delivery_wake_id,
            vec![neha::record::RunReply {
                run: delivery_wake_id,
                step: 1,
                consumed_steers: Vec::new(),
                consumed_deliveries: vec![evicted_child],
                content: None,
                calls: Vec::new(),
                usage: None,
                decision: None,
                web_activities: Vec::new(),
            }],
        );
        assert!(
            matches!(
                super::scan_hot_taint_axis(
                    &state,
                    &state.runs[&delivery_wake_id],
                    Axis::External
                ),
                super::TaintScan::Cold(ref cold) if cold.flags == vec![evicted_child]
            ),
            "active clean ProcessEvent with evicted consumed delivery must require cold check"
        );
        assert_eq!(
            super::known_run_external_tainted(&state, &state.runs[&delivery_wake_id]),
            None
        );
        assert!(super::run_external_tainted_hot(&state, delivery_wake_id));
    }

    #[test]
    fn a_stale_run_clone_reads_the_live_hot_taint_projection() {
        let owner = Id::new();
        let bot = Id::new();
        let home = Id::new();
        let chat = Id::new();
        let mut state = space_state(home, "local");
        let mut live: crate::state::RunView = serde_json::from_value(serde_json::json!({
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
        live.tainted = Some(true);
        live.external_taint = Some(true);
        let mut stale = live.clone();
        stale.tainted = None;
        stale.external_taint = None;
        state.runs.insert(live.id, live);

        assert_eq!(super::known_run_tainted(&state, &stale), Some(true));
        assert_eq!(
            super::known_run_external_tainted(&state, &stale),
            Some(true)
        );
        assert!(matches!(
            super::scan_hot_taint_axis(&state, &stale, Axis::Tainted),
            super::TaintScan::Known(true)
        ));
    }
}
