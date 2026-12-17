//! Run taint rules: which Runs have read untrusted text.
//!
//! These rules are pure State/StoreReader logic used by Auto review, run
//! completion, and replay tests.

use neha::id::Id;
use neha::time::Timestamp;
use serde_json::Value;

use crate::state::RunView;
use crate::store::read::SubagentQuery;
use crate::store::{ProjectedStore, StoreReader};

/// Returns the command identifier a Watcher trigger Run records for one fire.
///
/// The trigger Run is queued with the command derived from its quiet check
/// Run, so the Run's own `command` is the durable proof that its trigger text
/// carries command output. Nothing is read from another row or from the
/// prompt.
#[must_use]
pub fn watcher_trigger_command(work: Id, at: Timestamp) -> Id {
    command_for_check(crate::state::standing::standing_check_run_id(work, at))
}

fn command_for_check(check: Id) -> Id {
    Id::from_deterministic(0, &[b"standing-check-work", check.as_uuid().as_bytes()])
}

/// Returns whether one finished action's result may carry untrusted text.
///
/// A server's tool answer, a shell command, a file read, a skill's script, and
/// a screen or app snapshot all carry text the Run did not write. Plan and
/// memory answers, questions, and a Space listing are the Run's own state and
/// never taint it. A `space_read_context` Page read is external text too, but
/// it is decided by its arguments and outcome through [`reads_library_page`].
///
/// A Computer-local MCP server is the machine's own tool, like its shell or
/// screen, but only for the Computer that owns it: `home` is the Run's Home
/// Computer and `computer` is the Computer the action ran on. A read from any
/// other Computer, or one whose source the record does not name, is external.
/// PR4 will split the two levels further.
pub fn action_taints(
    tool: &str,
    server: Option<Id>,
    computer: Option<Id>,
    home: Option<Id>,
) -> bool {
    if let Some(server) = server {
        if !neha::computer::is_computer_mcp_server(server) {
            return true;
        }
        return home.is_none_or(|home| computer != Some(home));
    }
    tool == neha::tool::SHELL
        || tool == neha::tool::PROCESS_START
        || tool == neha::tool::PROCESS_READ
        || tool == neha::tool::PROCESS_STOP
        || tool == neha::tool::READ_FILE
        || tool == neha::tool::RUN_SKILL_SCRIPT
        || neha::tool::is_screen(tool)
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

/// The evidence a Hot scan could not decide and the record must answer.
struct ColdTaint {
    /// Consumed deliveries: a Run that is missing or is not `Some(false)`
    /// taints.
    flags: Vec<Id>,
    /// Prior turns of one Subagent, enumerated from the record.
    turns: Option<SubagentTurns>,
}

/// What a taint scan decided from Hot state alone.
enum TaintScan {
    /// The recorded evidence already decides the answer.
    Known(bool),
    /// Part of the evidence left Hot; the record decides it.
    Cold(ColdTaint),
}

/// Returns whether a Run begins with untrusted text already read.
///
/// A Run is tainted only by external untrusted text: a finished Action that
/// read a server, shell, file, skill script, screen, app, or Library Page; a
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
    let scan = match state.read() {
        Ok(state) => state
            .runs
            .get(&run)
            .map(|view| scan_hot_taint(&state, view)),
        Err(_) => None,
    };
    resolve_scan(&store.record().reader(), scan).await
}

/// Returns whether a replayed [`crate::state::State`] marks one Run tainted.
///
/// A replay has no Hot projection around it, so this reads the same rule with
/// a record reader for any evidence that is not resident.
pub async fn run_tainted_with(reader: &StoreReader, state: &crate::state::State, run: Id) -> bool {
    let scan = state.runs.get(&run).map(|view| scan_hot_taint(state, view));
    resolve_scan(reader, scan).await
}

/// Returns whether one Run in a Hot-only [`crate::state::State`] is tainted.
///
/// Unit tests replay raw events without a store. Evidence that left Hot fails
/// closed, the same answer an unreadable record gives.
pub fn run_tainted_hot(state: &crate::state::State, run: Id) -> bool {
    match state.runs.get(&run).map(|view| scan_hot_taint(state, view)) {
        Some(TaintScan::Known(tainted)) => tainted,
        Some(TaintScan::Cold(_)) | None => true,
    }
}

/// Returns one Run's taint when Hot state alone decides it, or `None` when
/// cold record evidence is still needed.
///
/// Synchronous cancellation paths (such as `RunStop`) persist this value on
/// `RunFinished` so a cleanly stopped parent does not later fail closed as
/// tainted for its surviving Subagent, while a tainted parent stays durably
/// marked tainted after eviction.
pub fn known_run_tainted(state: &crate::state::State, run: &RunView) -> Option<bool> {
    match scan_hot_taint(state, run) {
        TaintScan::Known(tainted) => Some(tainted),
        TaintScan::Cold(_) => None,
    }
}

/// Reads the recorded evidence for one Run.
fn scan_hot_taint(state: &crate::state::State, run: &RunView) -> TaintScan {
    scan_hot_taint_inner(state, run, true)
}

/// Evaluates whether a Subagent's parent Run is already tainted in Hot state,
/// or returns the evicted Run ids whose durable taint flags the record must
/// resolve.
pub fn parent_hot_taint(state: &crate::state::State, parent: Id) -> (bool, Vec<Id>) {
    let Some(view) = state.runs.get(&parent) else {
        return (false, vec![parent]);
    };
    match scan_hot_taint_inner(state, view, false) {
        TaintScan::Known(tainted) => (tainted, Vec::new()),
        TaintScan::Cold(cold) => (cold.turns.is_some(), cold.flags),
    }
}

/// Reads the recorded evidence for one Run, optionally inheriting the taint of
/// a Subagent's parent Run.
fn scan_hot_taint_inner(
    state: &crate::state::State,
    run: &RunView,
    follow_parent: bool,
) -> TaintScan {
    if run.tainted == Some(true) {
        return TaintScan::Known(true);
    }
    let mut tainted = false;
    let mut cold = ColdTaint {
        flags: Vec::new(),
        turns: None,
    };
    // A Watcher trigger Run's own persisted command marks it: the fire derives
    // that command from the quiet check it ran. No other row and no prompt
    // text is read, so a projection gap cannot make a Watcher Run look like a
    // Schedule Run.
    if watcher_trigger(run) {
        tainted = true;
    }
    // A process wake reads a terminal snapshot or process output the Bot did
    // not write. Its whole input is external text, so the Run is tainted
    // before it calls any tool; a prompt-injection attempt printed by a
    // program must never turn into an unreviewed write.
    if run.origin == neha::record::RunOrigin::ProcessEvent {
        tainted = true;
    }
    // A Subagent continuation turn reads the private history the earlier turns
    // left: its input, their answers, and their placeholders. A tainted earlier
    // turn therefore taints the continuation even when it calls no tool.
    // Likewise, a Subagent's delegated prompt (`subagent_spawn` or
    // `subagent_send`) comes from its parent Run, so a tainted parent taints
    // the child before it runs any tool of its own.
    if let Some(subagent) = run.subagent {
        if follow_parent && let Some(parent_id) = run.subagent_parent {
            let (parent_tainted, parent_cold) = parent_hot_taint(state, parent_id);
            if parent_tainted {
                tainted = true;
            }
            cold.flags.extend(parent_cold);
        }
        let mut hot = std::collections::HashMap::new();
        for prior in state.runs.values().filter(|other| {
            other.subagent == Some(subagent)
                && other.chat == run.chat
                && other.bot == run.bot
                && other.acting == run.acting
                && other.seq < run.seq
                && (other.input.is_some() || other.result.is_some() || other.status.is_terminal())
        }) {
            hot.insert(prior.id, prior.tainted);
            if prior.tainted != Some(false) {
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
    if run.actions.iter().any(|action| {
        action.finished
            && (action_taints(&action.tool, action.server, action.computer, home)
                || (action.status == neha::record::ActionStatus::Succeeded
                    && reads_library_page(&action.tool, &action.arguments)))
    }) {
        tainted = true;
    }
    for reply in state.run_replies(run.id) {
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
                        .map(|answer| subagent_detail_taint(answer)),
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
            match state.runs.get(child) {
                Some(view) if view.tainted != Some(false) => tainted = true,
                Some(_) => {}
                None => cold.flags.push(*child),
            }
        }
    }
    if tainted {
        return TaintScan::Known(true);
    }
    // An ended Run persists the answer its recorder reached. A record whose
    // end carries no value predates the field and fails closed: a restart must
    // never launder a Run it cannot prove clean.
    if let Some(tainted) = run.tainted {
        return TaintScan::Known(tainted);
    }
    if run.status.is_terminal() {
        return TaintScan::Known(true);
    }
    if cold.flags.is_empty() && cold.turns.is_none() {
        TaintScan::Known(false)
    } else {
        TaintScan::Cold(cold)
    }
}

/// Returns whether one Run's own record proves a Watcher trigger.
pub fn watcher_trigger(run: &RunView) -> bool {
    if run.quiet || run.origin != neha::record::RunOrigin::StandingWork {
        return false;
    }
    let (Some(work), Some(at)) = (run.standing_work, run.standing_scheduled_at) else {
        return false;
    };

    run.command == crate::state::taint::watcher_trigger_command(work, at)
}

/// Returns whether any evicted Run in `ids` cannot prove itself clean.
///
/// A missing row, an unreadable record, or a legacy Run with `tainted == None`
/// fails closed to tainted.
pub async fn cold_flags_tainted(reader: &StoreReader, ids: &[Id]) -> bool {
    if ids.is_empty() {
        return false;
    }
    let Ok(batch) = reader.runs_by_ids(ids).await else {
        return true;
    };
    let mut flags = std::collections::HashMap::new();
    for snapshot in batch.runs {
        flags.insert(snapshot.run.id, snapshot.run.tainted);
    }
    ids.iter()
        .any(|run| flags.get(run).copied().flatten() != Some(false))
}

/// Resolves the evidence a Hot scan could not decide.
async fn resolve_scan(reader: &StoreReader, scan: Option<TaintScan>) -> bool {
    let Some(scan) = scan else {
        return true;
    };
    let TaintScan::Cold(cold) = scan else {
        let TaintScan::Known(tainted) = scan else {
            unreachable!("a scan is known or cold")
        };
        return tainted;
    };
    // A child, parent, or earlier turn the record no longer names cannot prove
    // itself clean, so an unreadable or missing row fails closed.
    if cold_flags_tainted(reader, &cold.flags).await {
        return true;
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
            return true;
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
            return true;
        }
        for prior in batch.runs.iter().filter(|prior| prior.seq < turns.before) {
            let flag = turns
                .hot
                .get(&prior.id)
                .copied()
                .flatten()
                .or(prior.tainted);
            if flag != Some(false) {
                return true;
            }
        }
    }
    false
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
