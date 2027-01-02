//! Which Runs belong to one Board Task's current claim.
//!
//! A Task is worked by one Run at a time, but that Run can end while the
//! Subagents it spawned still work, and the result of a child arrives through
//! a delivery Run. The Task therefore owns a *claim chain*: the binding Run,
//! every delivery Run that continued it, and the Subagent Runs those Runs
//! spawned.
//!
//! The chain is carried by the record itself. A delivery Run whose Task is a
//! Board Task names the binding Run it continues in `subagent_parent`; a child
//! Subagent names the Run that spawned it in the same field. Walking those
//! links back from `task.active_run` reaches the Run that started this claim,
//! and nothing outside that walk is part of the Task: another Bot's Run in the
//! same Thread, a User Run, a Handoff, or an Automation check never blocks,
//! settles, or consumes with it.
//!
//! This module is the one place that decides membership. Hot state answers it
//! for active Runs; a binding that ended before a restart lives only in the
//! projection, so [`resolve`] completes the walk with point reads of the
//! missing Runs. No start scans or replays events to repair a chain
//! (`specs/space/cluster.md`).

use std::collections::HashSet;

use neha::id::Id;
use neha::record::{RunOrigin, TaskState};
use neha::seq::Seq;

use super::{ReplayState, RunView, SharedState, State, TaskView};

/// How one Run relates to a Task's current claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    /// The Run carries this claim or is a Subagent it spawned.
    Member,
    /// The Run is outside the claim.
    Foreign,
    /// The claim could not be read far enough to tell.
    Unknown,
}

/// The Runs of one Board Task's current claim.
#[derive(Clone, Debug)]
pub struct TaskChain {
    /// The Task whose claim this is.
    pub task: TaskView,
    /// The binding Run, then the delivery Runs it continued, newest first.
    pub claim: Vec<Id>,
    /// The enqueue cursor of every Run in `claim`.
    claim_seqs: Vec<Seq>,
    /// The Subagent Runs the claim spawned.
    pub children: HashSet<Id>,
    /// The Acting User every claim Run shares, once one was read.
    acting: Option<Id>,
    /// The claim Run whose delivery predecessor is not resident in Hot state.
    ///
    /// [`resolve`] reads it from the projection and continues the walk; a
    /// reader that only has Hot state must answer [`Relation::Unknown`] rather
    /// than treat the claim as complete.
    unresolved: Option<Id>,
    /// Whether every claim Run the walk needed was read.
    complete: bool,
}

impl TaskChain {
    /// Returns the Run bound to the Task, when the Task is still bound.
    #[must_use]
    pub fn bound(&self) -> Option<Id> {
        let active = self.task.active_run?;
        self.claim.first().copied().filter(|first| *first == active)
    }

    /// Whether `run` carries the Task's claim (the binding or a delivery Run).
    #[must_use]
    pub fn is_claim(&self, run: Id) -> bool {
        self.claim.contains(&run)
    }

    /// Whether `run` is one of the Subagents this claim spawned.
    #[must_use]
    pub fn is_child(&self, run: Id) -> bool {
        self.children.contains(&run)
    }

    /// The cursor the claim started at: the Run that opened it.
    #[must_use]
    pub fn claim_start(&self) -> Option<Seq> {
        self.claim_seqs.last().copied()
    }

    /// The Acting User the claim Runs share, once one was read.
    #[must_use]
    pub fn acting(&self) -> Option<Id> {
        self.acting
    }

    /// Whether every claim Run the walk needed was read.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.complete && self.unresolved.is_none()
    }

    /// Returns the claim Run whose predecessor is missing, when one is.
    #[must_use]
    pub fn unresolved_run(&self) -> Option<Id> {
        self.unresolved
    }

    /// How one Run relates to this claim.
    #[must_use]
    pub fn relation(&self, run: &RunView) -> Relation {
        if self.is_claim(run.id) || self.is_child(run.id) {
            return Relation::Member;
        }
        if self.is_complete() || !self.in_scope(run) {
            return Relation::Foreign;
        }
        // A delivery Run, a bound ProcessEvent wake, or a Subagent of the
        // Thread could continue a claim Run this reader could not read; only
        // the record can tell.
        if matches!(
            run.origin,
            RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
        ) || run.subagent.is_some()
        {
            Relation::Unknown
        } else {
            Relation::Foreign
        }
    }

    /// Whether a Run works this Task's Conversation and Thread.
    fn in_scope(&self, run: &RunView) -> bool {
        run.chat == self.task.group
            && run.thread_id.unwrap_or(run.message) == self.task.thread
            && self.task.claimed_by.is_none_or(|bot| run.bot == bot)
    }

    /// The live claim Runs and children to end when the Task settles.
    ///
    /// A delivery Run the claim queued but the Task never bound continues a
    /// claim Run all the same: a settled Task leaves it no result to read, so
    /// it ends with the lanes that did bind.
    pub fn ending_runs(&self, state: &State) -> Vec<Id> {
        let mut runs = self
            .claim
            .iter()
            .copied()
            .filter(|run| {
                state
                    .runs
                    .get(run)
                    .is_some_and(|run| run.status.is_active())
            })
            .collect::<Vec<_>>();
        let mut deliveries = state
            .runs
            .values()
            .filter(|run| self.continues_claim(run))
            .filter(|run| !runs.contains(&run.id))
            .map(|run| run.id)
            .collect::<Vec<_>>();
        deliveries.sort_unstable();
        runs.extend(deliveries);
        let mut children = self
            .children
            .iter()
            .filter_map(|run| state.runs.get(run))
            .filter(|run| run.status.is_active())
            .collect::<Vec<_>>();
        children.sort_by_key(|run| run.seq);
        runs.extend(children.into_iter().map(|run| run.id));
        runs
    }

    /// Whether one active Run is a delivery or process wake this claim queued
    /// and the Task has not yet bound.
    #[must_use]
    pub fn continues_claim(&self, run: &RunView) -> bool {
        matches!(
            run.origin,
            RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
        ) && run.status.is_active()
            && self.in_scope(run)
            && self.acting.is_none_or(|acting| run.acting == acting)
            && run
                .subagent_parent
                .is_some_and(|parent| self.is_claim(parent))
    }
}

impl State {
    /// Returns the claim chain of one Task from Hot state.
    ///
    /// A claim Run that ended before a restart may be absent; the chain then
    /// reports itself incomplete instead of pretending the walk found the Run
    /// that started the claim.
    pub fn task_chain(&self, task: &TaskView) -> TaskChain {
        task_chain_from(task, |id| self.runs.get(id), || self.runs.values())
    }
}

/// Returns the Subagent Runs whose recorded parent is on this claim.
///
/// The parent may have left Hot state; its enqueue cursor was read with the
/// rest of the claim, so the ordering still says whether the child was
/// queued after the Run that spawned it. A claim whose cursor the walk did
/// not read cannot vouch for a child of that Run, and the child is left out
/// until [`resolve`] completes the walk.
fn claim_children<'a>(
    task: &TaskView,
    claim: &[Id],
    claim_seqs: &[Seq],
    acting: Option<Id>,
    runs: impl Iterator<Item = &'a RunView>,
) -> HashSet<Id> {
    let mut children = HashSet::new();
    for run in runs {
        if run.subagent.is_none() {
            continue;
        }
        let Some(parent_id) = run.subagent_parent else {
            continue;
        };
        let Some(index) = claim.iter().position(|id| *id == parent_id) else {
            continue;
        };
        let Some(parent_seq) = claim_seqs.get(index) else {
            continue;
        };
        let in_scope = run.chat == task.group
            && run.thread_id.unwrap_or(run.message) == task.thread
            && task.claimed_by == Some(run.bot)
            && acting.is_none_or(|acting| run.acting == acting);
        // A child is queued after the Run that spawned it, for the same
        // Acting User.
        let ordered = run.seq > *parent_seq;
        if in_scope && ordered {
            children.insert(run.id);
        }
    }
    children
}

fn task_chain_from<'a, I>(
    task: &TaskView,
    lookup: impl Fn(&Id) -> Option<&'a RunView>,
    runs: impl Fn() -> I,
) -> TaskChain
where
    I: Iterator<Item = &'a RunView>,
{
    let mut claim = Vec::new();
    let mut claim_seqs = Vec::new();
    let mut acting = None;
    let mut unresolved = None;
    let mut complete = true;
    let mut current = task.active_run;
    while let Some(run_id) = current {
        // A claim is as long as its deliveries made it, and a User Message
        // lets a Task spend its delivery budget again, so the walk follows
        // every link. A loop is impossible: each link's enqueue cursor is
        // strictly earlier than the one before it.
        if claim.contains(&run_id) {
            complete = false;
            break;
        }
        claim.push(run_id);
        let Some(run) = lookup(&run_id) else {
            unresolved = Some(run_id);
            break;
        };
        if !claim_run_belongs(task, run)
            || acting.is_some_and(|acting| acting != run.acting)
            || claim_seqs.last().is_some_and(|seq| run.seq >= *seq)
        {
            complete = false;
            break;
        }
        acting.get_or_insert(run.acting);
        claim_seqs.push(run.seq);
        match (run.origin, run.subagent_parent) {
            (RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent, Some(parent)) => {
                current = Some(parent)
            }
            (RunOrigin::BoardTask, _) => break,
            _ => {
                // A chain that ends anywhere else is a link the record does
                // not explain, not a claim.
                complete = false;
                break;
            }
        }
    }
    let children = claim_children(task, &claim, &claim_seqs, acting, runs());
    TaskChain {
        task: task.clone(),
        claim,
        claim_seqs,
        children,
        acting,
        unresolved,
        complete,
    }
}

impl ReplayState {
    /// Returns the claim chain of one Task from Hot state and the cold
    /// terminal snapshot.
    #[must_use]
    pub fn task_chain(&self, task: &TaskView) -> TaskChain {
        task_chain_from(task, |id| self.run_record(*id), || self.all_runs())
    }
}

/// Whether one Run works the Task's claim.
///
/// A claim Run is of the Task's Bot, in its Conversation and Thread, and was
/// queued before the Run that follows it.
fn claim_run_belongs(task: &TaskView, run: &RunView) -> bool {
    run.chat == task.group
        && run.thread_id.unwrap_or(run.message) == task.thread
        && task.claimed_by == Some(run.bot)
}

/// Completes one Task's claim chain with the claim Runs only the projection
/// holds.
///
/// A binding Run that ended before a restart leaves Hot state, but its id and
/// its own delivery link are still in `runs`. The walk reads at most one
/// missing Run per hop, and a read that fails leaves the chain incomplete so
/// every caller stays conservative instead of settling on a partial claim.
pub async fn resolve(
    reader: &crate::store::StoreReader,
    state: &SharedState,
    task: &TaskView,
) -> Result<TaskChain, crate::store::StoreError> {
    let mut chain = {
        let state = state.read().map_err(|_| {
            crate::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        state.task_chain(task)
    };
    while let Some(missing) = chain.unresolved_run() {
        let rows = reader.runs_by_ids(&[missing]).await?.runs;
        let Some(run) = rows.into_iter().next().map(|snapshot| snapshot.run) else {
            // The record does not hold the Run: the claim cannot be walked to
            // its start, and no reader may guess what it contained.
            chain.unresolved = None;
            chain.complete = false;
            return Ok(chain);
        };
        if !claim_run_belongs(task, &run) {
            chain.unresolved = None;
            chain.complete = false;
            return Ok(chain);
        }
        let successor = chain.claim_seqs.last().copied();
        if successor.is_some_and(|seq| run.seq >= seq)
            || chain.acting.is_some_and(|acting| acting != run.acting)
        {
            chain.unresolved = None;
            chain.complete = false;
            return Ok(chain);
        }
        chain.acting.get_or_insert(run.acting);
        chain.unresolved = None;
        // The claim's children are Hot runs; the Run just read only extends
        // the walk.
        match (run.origin, run.subagent_parent) {
            (RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent, Some(parent)) => {
                chain.claim.push(parent);
                chain.claim_seqs.push(run.seq);
                chain.unresolved = Some(parent);
            }
            // Same rule as the Hot walk: only a Board Task Run opens a claim.
            (RunOrigin::BoardTask, _) => chain.claim_seqs.push(run.seq),
            _ => {
                // A link that ends anywhere else is one the record does not
                // explain, so the walk cannot vouch for anything behind it.
                chain.complete = false;
                chain.claim_seqs.push(run.seq);
            }
        }
    }
    if chain.is_complete() {
        // The cold claim Runs now carry their cursors, so the children the walk
        // could not order before are known.
        let state = state.read().map_err(|_| {
            crate::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        let children = claim_children(
            task,
            &chain.claim,
            &chain.claim_seqs,
            chain.acting,
            state.runs.values(),
        );
        chain.children = children;
    }
    Ok(chain)
}

/// Whether a Task state still answers the continuation question.
#[must_use]
pub fn is_bound(state: TaskState) -> bool {
    matches!(state, TaskState::Claimed | TaskState::Blocked)
}

/// Whether a Task currently holds a bound claim with a live binding Run.
///
/// An unbound `Blocked` Task (`active_run == None`) has no claim to continue:
/// treating it as bound would settle a Task waiting for a person.
#[must_use]
pub fn is_bound_task(task: &TaskView) -> bool {
    task.active_run.is_some() && is_bound(task.state)
}

/// Whether one Run is part of a Board Task's claim by its own record: the Run
/// that opened a claim, or a delivery Run that continued one.
///
/// An ordinary delivery Run has no predecessor, so it never is.
#[must_use]
pub fn is_claim_run(run: &RunView) -> bool {
    run.origin == RunOrigin::BoardTask
        || (matches!(
            run.origin,
            RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
        ) && run.subagent_parent.is_some())
}

/// Whether `run`, which may derive, may act on the Subagent lane whose Run is
/// `child`: continue it, or stop it.
///
/// `parent` is the Run that spawned or continued `child`, read from Hot state
/// or the projection; a parent the record no longer holds proves nothing.
/// While a Task is bound, only its claim acts on the children that claim
/// spawned. Once no Task holds the Thread, ordinary Runs keep the ordinary
/// rule over ordinary lanes, and neither side reaches the other's: a Task's
/// Run owns no lane any more, and an ended claim's lane stays closed.
pub fn may_touch_lane(
    run: &RunView,
    child: &RunView,
    parent: Option<&RunView>,
    task: Option<&TaskView>,
    chain: Option<&TaskChain>,
) -> bool {
    let Some(task) = task else {
        return true;
    };
    if is_bound_task(task) {
        let Some(chain) = chain else {
            return false;
        };
        // A lane that already finished is still the claim's: its Run names
        // the claim Run that spawned it.
        return chain.is_claim(run.id)
            && (chain.is_child(child.id)
                || child
                    .subagent_parent
                    .is_some_and(|parent| chain.is_claim(parent)));
    }
    !is_claim_run(run) && parent.is_some_and(|parent| !is_claim_run(parent))
}

/// Whether one Run may derive a Subagent from the claim it works.
///
/// `task` is the Task of the Run's Thread and `chain` its claim. A request
/// whose claim could not be read is refused: starting a lane the Task cannot
/// own would leave it without a settlement.
pub fn may_derive(run: &RunView, task: Option<&TaskView>, chain: Option<&TaskChain>) -> bool {
    let Some(task) = task else {
        return true;
    };
    if is_bound_task(task) {
        let Some(chain) = chain else {
            return false;
        };
        return matches!(chain.relation(run), Relation::Member) && chain.is_claim(run.id);
    }
    // An ended Task keeps the Runs of its old claim out, and every other Run of
    // the Thread follows the ordinary rule. An ordinary delivery Run has no
    // predecessor, so it is not a claim Run and may start its own lanes.
    !is_claim_run(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::time::Timestamp;

    /// The ids one Task's Thread shares with the Runs of its claim.
    struct Ids {
        bot: Id,
        acting: Id,
        group: Id,
        thread: Id,
        task: Id,
    }

    fn ids() -> Ids {
        Ids {
            bot: Id::new(),
            acting: Id::new(),
            group: Id::new(),
            thread: Id::new(),
            task: Id::new(),
        }
    }

    fn task(ids: &Ids, binding: Id) -> TaskView {
        TaskView {
            task: ids.task,
            group: ids.group,
            root_message: ids.thread,
            origin_message: None,
            external_taint: None,
            thread: ids.thread,
            title: None,
            owner: ids.acting,
            assignee: Some(ids.bot),
            tags: Vec::new(),
            needs: Vec::new(),
            state: TaskState::Claimed,
            active_run: Some(binding),
            claimed_by: Some(ids.bot),
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        }
    }

    /// Inserts one main Run of the Task's Thread.
    fn run(state: &mut State, ids: &Ids, seq: &str, origin: RunOrigin, parent: Option<Id>) -> Id {
        let id = Id::new();
        let mut view: RunView = serde_json::from_value(serde_json::json!({
            "id": id,
            "chat": ids.group,
            "bot": ids.bot,
            "acting": ids.acting,
            "command": id,
            "message": ids.thread,
            "seq": seq,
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
            "subagent": null,
        }))
        .unwrap();
        view.origin = origin;
        view.subagent_parent = parent;
        state.runs.insert(id, view);
        id
    }

    /// Inserts one Subagent Run spawned by `parent`.
    fn child(state: &mut State, ids: &Ids, parent: Id) -> Id {
        let id = Id::new();
        let mut view: RunView = serde_json::from_value(serde_json::json!({
            "id": id,
            "chat": ids.group,
            "bot": ids.bot,
            "acting": ids.acting,
            "command": id,
            "message": ids.thread,
            "seq": "99",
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
            "subagent": Id::new(),
        }))
        .unwrap();
        view.origin = RunOrigin::Subagent;
        view.subagent_parent = Some(parent);
        state.runs.insert(id, view);
        id
    }

    #[test]
    fn a_claim_walks_its_deliveries_and_children() {
        let ids = ids();
        let mut state = State::default();
        let origin = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        let first = run(
            &mut state,
            &ids,
            "2",
            RunOrigin::SubagentDelivery,
            Some(origin),
        );
        let binding = run(
            &mut state,
            &ids,
            "3",
            RunOrigin::SubagentDelivery,
            Some(first),
        );
        let task = task(&ids, binding);
        let origin_child = child(&mut state, &ids, origin);
        let delivery_child = child(&mut state, &ids, first);
        let ordinary = run(&mut state, &ids, "4", RunOrigin::User, None);

        let chain = state.task_chain(&task);
        assert_eq!(chain.bound(), Some(binding));
        assert_eq!(chain.claim, vec![binding, first, origin]);
        assert!(chain.is_child(origin_child));
        assert!(chain.is_child(delivery_child));
        assert!(chain.is_complete());
        assert_eq!(chain.relation(&state.runs[&binding]), Relation::Member);
        assert_eq!(chain.relation(&state.runs[&origin_child]), Relation::Member);
        assert_eq!(
            chain.relation(&state.runs[&ordinary]),
            Relation::Foreign,
            "a User Run of the Thread is not part of the Task"
        );
        assert!(
            !state.may_consume_deliveries_for_task(&state.runs[&ordinary], Some(&task)),
            "while the Task is bound only its claim consumes results"
        );
    }

    #[test]
    fn a_child_of_another_run_is_not_a_participant() {
        let ids = ids();
        let mut state = State::default();
        let origin = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        let binding = run(
            &mut state,
            &ids,
            "2",
            RunOrigin::SubagentDelivery,
            Some(origin),
        );
        let task = task(&ids, binding);
        let ordinary = run(&mut state, &ids, "3", RunOrigin::User, None);
        let stray = child(&mut state, &ids, ordinary);

        let chain = state.task_chain(&task);
        assert!(chain.is_complete());
        assert!(!chain.is_child(stray));
        assert_eq!(chain.relation(&state.runs[&stray]), Relation::Foreign);
    }

    #[test]
    fn an_evicted_predecessor_leaves_the_claim_unresolved() {
        let ids = ids();
        let mut state = State::default();
        let origin = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        let binding = run(
            &mut state,
            &ids,
            "2",
            RunOrigin::SubagentDelivery,
            Some(origin),
        );
        let task = task(&ids, binding);
        // The recorded origin Run ended before this view and left Hot state.
        state.runs.remove(&origin);
        let cold_child = child(&mut state, &ids, origin);

        let chain = state.task_chain(&task);
        assert_eq!(chain.claim, vec![binding, origin]);
        assert_eq!(chain.unresolved_run(), Some(origin));
        assert!(!chain.is_complete());
        assert_eq!(
            chain.relation(&state.runs[&cold_child]),
            Relation::Unknown,
            "a Subagent whose parent is not readable could belong to the claim"
        );
    }

    #[test]
    fn a_hop_out_of_scope_breaks_the_claim() {
        let ids = ids();
        let mut state = State::default();
        let other_bot = Id::new();
        let origin = {
            let id = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
            state.runs.get_mut(&id).unwrap().bot = other_bot;
            id
        };
        let binding = run(
            &mut state,
            &ids,
            "2",
            RunOrigin::SubagentDelivery,
            Some(origin),
        );
        let task = task(&ids, binding);

        let chain = state.task_chain(&task);
        assert!(!chain.is_complete(), "another Bot's Run cannot precede it");
    }

    #[test]
    fn a_claim_is_walked_to_its_start_however_many_deliveries_continued_it() {
        let ids = ids();
        let mut state = State::default();
        // The delivery budget allows 64 deliveries, and the Run that opened
        // the claim makes the chain one Run longer.
        const DELIVERIES: i64 = 64;
        let origin = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        let mut previous = origin;
        for seq in 2..=(DELIVERIES + 1) {
            previous = run(
                &mut state,
                &ids,
                &seq.to_string(),
                RunOrigin::SubagentDelivery,
                Some(previous),
            );
        }
        let task = task(&ids, previous);

        let chain = state.task_chain(&task);
        assert!(
            chain.is_complete(),
            "a chain the budget allows is a complete claim, not a broken record"
        );
        assert_eq!(chain.claim.len(), DELIVERIES as usize + 1);
        assert_eq!(chain.claim.last(), Some(&origin));
        assert_eq!(chain.claim_start().map(|seq| seq.as_i64()), Some(1));
        assert_eq!(chain.relation(&state.runs[&origin]), Relation::Member);
    }

    #[test]
    fn a_chain_that_does_not_end_in_a_board_task_run_is_no_claim() {
        let ids = ids();
        let mut state = State::default();
        // A delivery that continues an ordinary Run of the Thread did not
        // continue a Task's claim: the record cannot explain the link.
        let outside = run(&mut state, &ids, "1", RunOrigin::User, None);
        let binding = run(
            &mut state,
            &ids,
            "2",
            RunOrigin::SubagentDelivery,
            Some(outside),
        );
        let task = task(&ids, binding);

        let chain = state.task_chain(&task);
        assert!(
            !chain.is_complete(),
            "a claim opens with a Board Task Run, whatever else continues it"
        );
        assert_eq!(
            chain.relation(&state.runs[&binding]),
            Relation::Member,
            "the binding itself is still known"
        );
    }

    #[test]
    fn a_child_of_another_acting_user_is_not_a_participant() {
        let ids = ids();
        let mut state = State::default();
        let origin = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        let own = child(&mut state, &ids, origin);
        let task = task(&ids, origin);
        // The same Bot and Thread, but a child another User acts for.
        let foreign = child(&mut state, &ids, origin);
        state.runs.get_mut(&foreign).unwrap().acting = Id::new();

        let chain = state.task_chain(&task);
        assert!(chain.is_complete());
        assert!(chain.is_child(own));
        assert!(
            !chain.is_child(foreign),
            "a child belongs to a claim only for the User its claim acts for"
        );
        assert_eq!(chain.relation(&state.runs[&foreign]), Relation::Foreign);
        assert!(
            !chain.ending_runs(&state).contains(&foreign),
            "the cascade of a settlement does not end another User's child"
        );
    }

    #[test]
    fn a_lane_answers_only_to_the_claim_that_spawned_it() {
        let ids = ids();
        let mut state = State::default();
        let binding = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        let ordinary = run(&mut state, &ids, "2", RunOrigin::User, None);
        let own = child(&mut state, &ids, binding);
        let foreign = child(&mut state, &ids, ordinary);
        let follow_up = run(&mut state, &ids, "3", RunOrigin::User, None);
        let mut task = task(&ids, binding);
        let views = state.runs.clone();
        let (binding, ordinary, own, foreign, follow_up) = (
            &views[&binding],
            &views[&ordinary],
            &views[&own],
            &views[&foreign],
            &views[&follow_up],
        );

        // While the Task is bound, only its claim reaches its own children.
        let chain = state.task_chain(&task);
        assert!(may_touch_lane(
            binding,
            own,
            Some(binding),
            Some(&task),
            Some(&chain)
        ));
        assert!(
            !may_touch_lane(binding, foreign, Some(ordinary), Some(&task), Some(&chain)),
            "a Task's binding never reaches an ordinary lane"
        );
        assert!(
            !may_touch_lane(ordinary, own, Some(binding), Some(&task), Some(&chain)),
            "an ordinary Run never reaches a Task's child"
        );
        assert!(
            !may_touch_lane(ordinary, foreign, Some(ordinary), Some(&task), Some(&chain)),
            "no Run derives in a Thread a Task holds, so no Run touches a lane"
        );

        // Once no Task holds the Thread, ordinary Runs keep ordinary lanes.
        task.state = TaskState::Ready;
        assert!(may_touch_lane(
            follow_up,
            foreign,
            Some(ordinary),
            Some(&task),
            None
        ));
        assert!(
            !may_touch_lane(binding, own, Some(binding), Some(&task), None),
            "a released claim owns no lane"
        );
        assert!(
            !may_touch_lane(follow_up, own, Some(binding), Some(&task), None),
            "an ended claim's lane stays closed"
        );
        assert!(
            !may_touch_lane(follow_up, foreign, None, Some(&task), None),
            "a parent the record lost proves nothing"
        );
        assert!(may_touch_lane(follow_up, foreign, None, None, None));
    }

    #[test]
    fn a_settlement_ends_the_queued_delivery_the_claim_never_bound() {
        let ids = ids();
        let mut state = State::default();
        let origin = run(&mut state, &ids, "1", RunOrigin::BoardTask, None);
        // The Run that opened the claim ended before its delivery continued it.
        state.runs.get_mut(&origin).unwrap().status = neha::record::RunStatus::Succeeded;
        let binding = run(
            &mut state,
            &ids,
            "2",
            RunOrigin::SubagentDelivery,
            Some(origin),
        );
        let task = task(&ids, binding);
        // A delivery Run the claim queued after the Task stopped binding to
        // new deliveries: it continues the claim without being part of it.
        let unbound = run(
            &mut state,
            &ids,
            "3",
            RunOrigin::SubagentDelivery,
            Some(origin),
        );
        // An ordinary delivery, and one continuing a Run outside the claim,
        // belong to other work.
        let ordinary = run(&mut state, &ids, "4", RunOrigin::SubagentDelivery, None);
        let outside = run(&mut state, &ids, "5", RunOrigin::User, None);
        let foreign = run(
            &mut state,
            &ids,
            "6",
            RunOrigin::SubagentDelivery,
            Some(outside),
        );
        for queued in [unbound, ordinary, foreign] {
            state.runs.get_mut(&queued).unwrap().status = neha::record::RunStatus::Queued;
        }

        let chain = state.task_chain(&task);
        let mut ended = chain.ending_runs(&state);
        ended.sort_unstable();
        let mut expected = vec![binding, unbound];
        expected.sort_unstable();
        assert_eq!(
            ended, expected,
            "the cascade ends the binding and the claim's queued delivery only"
        );
    }
}
