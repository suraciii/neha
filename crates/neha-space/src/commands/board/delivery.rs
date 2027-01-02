//! The claim side of the Board: the cascade drafts a settled claim writes,
//! the claim a write resolves, and the delivery decision a finished child
//! gets from the Bot layer while it holds the gate.

use super::*;

/// Builds the drafts that end every live participant of a settled Task claim.
///
/// The Board owns the claim and its cascade; this is the command-plane entry
/// the Bot layer calls, so no Bot module depends on the Board module directly.
pub(crate) fn claim_cascade_drafts(
    state: &neha_record::state::State,
    chain: &neha_record::state::TaskChain,
    pending_approvals: &std::collections::HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    crate::board::cascade_drafts(state, chain, pending_approvals)
}

/// Builds the cascade drafts while leaving `skip` Runs running.
pub(crate) fn claim_cascade_drafts_except(
    state: &neha_record::state::State,
    chain: &neha_record::state::TaskChain,
    skip: &std::collections::HashSet<Id>,
    pending_approvals: &std::collections::HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    crate::board::cascade_drafts_except(state, chain, skip, pending_approvals)
}

/// The retryable refusal of a write that needs a Task's whole claim.
///
/// The record does not hold every Run of the claim, so neither its
/// participants nor the Run that opened it can be named. Nothing is written:
/// a write on what could be found would stop only some of the participants,
/// or queue a delivery the reactor then refuses to bind.
pub(crate) fn claim_unreadable() -> ApiError {
    ApiError::unavailable("the Task's claim cannot be read from the record right now; try again")
}

/// Resolves one Task's claim, or refuses the write that needs it.
pub(crate) async fn resolve_claim(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    task: &TaskView,
) -> Result<neha_record::state::TaskChain, ApiError> {
    let chain = neha_record::state::task_chain::resolve(&store.reader(), state, task)
        .await
        .map_err(store_error)?;
    if !chain.is_complete() {
        return Err(claim_unreadable());
    }
    Ok(chain)
}

/// What a Task does with one finished child its own claim did not spawn.
///
/// The argument says whether the record names the child's parent as a claim
/// Run. A claim Run's child belongs to that claim - the ended claim's stays
/// unread - and a parent the record cannot name may belong to a cancelled
/// claim, so neither wakes as ordinary work. A child of an ordinary Run wakes
/// like any Chat or Group result, whatever Task lives beside it.
fn delivery_for_orphan(parent_is_claim: Option<bool>, excluded_runs: Vec<Id>) -> DeliveryDecision {
    match parent_is_claim {
        Some(false) => DeliveryDecision::Ordinary { excluded_runs },
        Some(true) | None => DeliveryDecision::Wait,
    }
}

/// Returns active main Runs in `(bot, child.chat, child.acting, thread)` that
/// belong to `chain` or a `BoardTask` origin, so ordinary delivery on a mixed
/// Thread never lets claim-lane work suppress an ordinary child's wake-up.
fn excluded_claim_runs(
    state: &neha_record::state::State,
    bot: Id,
    child: &neha_record::state::RunView,
    chain: &neha_record::state::task_chain::TaskChain,
) -> Vec<Id> {
    let thread = state.run_thread_id(child);
    let mut excluded: Vec<Id> = state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.subagent.is_none()
                && run.status.is_active()
                && state.run_thread_id(run) == thread
                && (run.origin == neha::record::RunOrigin::BoardTask
                    || chain.is_claim(run.id)
                    || run
                        .subagent_parent
                        .is_some_and(|parent| chain.is_claim(parent)))
        })
        .map(|run| run.id)
        .collect();
    excluded.sort_unstable();
    excluded
}

/// What the delivery queue does for one finished Subagent.
///
/// The queue holds the Bot's gate when it asks, so the decision and the write
/// that records it see the same record. The reply names no Run or Message the
/// caller has to assemble: a `Continue` names the binding Run the next delivery
/// Run continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryDecision {
    /// The child's Thread is not a live Board Task claim: use the ordinary rule,
    /// ignoring any active Runs in `excluded_runs` that belong to a Task claim.
    Ordinary { excluded_runs: Vec<Id> },
    /// Queue one delivery Run continuing this binding Run.
    Continue { parent: Id },
    /// Nothing to queue now: the claim is not ready, or this result is stale.
    Wait,
    /// The exhausted wake-up budget failed the Task; schedule this Group once
    /// the caller releases the Bot's gate.
    Settled { chat: Id },
}

/// Returns where the Run that spawned one Child came from.
///
/// The parent may have ended and left Hot state, so the query reads the
/// projection row when Hot no longer holds it.
async fn child_parent(
    plane: &crate::commands::plane::CommandPlane,
    child: &neha_record::state::RunView,
) -> Result<Option<neha_record::state::RunView>, ApiError> {
    let Some(parent) = child.subagent_parent else {
        return Ok(None);
    };
    let hot = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .runs
        .get(&parent)
        .cloned();
    if hot.is_some() {
        return Ok(hot);
    }
    plane
        .store
        .reader()
        .run_by_id(parent)
        .await
        .map_err(store_error)
}

/// Decides what one finished Subagent of a Board Task implies.
///
/// The caller holds the Bot's gate, so the claim, the binding, and the budget
/// cannot move between this decision and the write it implies. The method takes
/// no lock the caller holds and schedules nothing: the caller releases the gate
/// before it wakes a pump.
pub(crate) async fn delivery_decision_locked(
    plane: &crate::commands::plane::CommandPlane,
    bot: Id,
    child: &neha_record::state::RunView,
) -> Result<DeliveryDecision, ApiError> {
    let (thread, threaded) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if neha_record::state::StateAccess::container_kind(&*state, child.chat).is_none()
            || state.container_archived(child.chat)
        {
            return Ok(DeliveryDecision::Wait);
        }
        (
            state.run_thread(child),
            state.is_threaded_container(child.chat),
        )
    };
    if threaded {
        let archived = plane
            .store
            .reader()
            .thread(Some(child.chat), thread)
            .await
            .map_err(store_error)?;
        if archived.is_none_or(|thread| thread.archived_at.is_some()) {
            return Ok(DeliveryDecision::Wait);
        }
    }
    let task = plane
        .store
        .reader()
        .task_for_thread(child.chat, thread)
        .await
        .map_err(store_error)?;
    let Some(task) = task else {
        return Ok(DeliveryDecision::Ordinary {
            excluded_runs: Vec::new(),
        });
    };
    // A Task that no longer owns a claim leaves its old results alone, but the
    // Thread is ordinary again: a Child an ordinary Run spawned reads like any
    // Chat or Group result, while a Child of the ended claim neither wakes nor
    // becomes a new delivery.
    if !crate::board::is_bound_task(&task) {
        let parent = child_parent(plane, child).await?;
        let parent_is_claim = parent
            .as_ref()
            .map(neha_record::state::task_chain::is_claim_run);
        let excluded_runs = if parent_is_claim == Some(false) {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let chain = state.task_chain(&task);
            excluded_claim_runs(&state, bot, child, &chain)
        } else {
            Vec::new()
        };
        return Ok(delivery_for_orphan(parent_is_claim, excluded_runs));
    }
    let chain = neha_record::state::task_chain::resolve(&plane.store.reader(), &plane.state, &task)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // A delivery continues a claim the record can walk to its start: on a
    // partial one the reactor would refuse the binding it implies.
    if !chain.is_complete() {
        return Ok(DeliveryDecision::Wait);
    }
    let Some(binding) = chain.bound() else {
        return Ok(DeliveryDecision::Wait);
    };
    // Only a Subagent this claim spawned may continue it. The child may have
    // left Hot state already, so its own recorded parent decides: a child of
    // an earlier claim, or of an ordinary Run of the same Thread, is stale.
    let in_claim = child
        .subagent_parent
        .is_some_and(|parent| chain.is_claim(parent))
        || chain.is_child(child.id);
    if !in_claim {
        // An ordinary child is ordinary Group work even while a Task lives
        // beside it: it follows its own scope, not the Task's acting User, and
        // its own delivery wakes it without touching the Task's binding.
        let parent = child_parent(plane, child).await?;
        let parent_is_claim = parent
            .as_ref()
            .map(neha_record::state::task_chain::is_claim_run);
        let excluded_runs = if parent_is_claim == Some(false) {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            excluded_claim_runs(&state, bot, child, &chain)
        } else {
            Vec::new()
        };
        return Ok(delivery_for_orphan(parent_is_claim, excluded_runs));
    }
    // The claim's own child must work this Task: its Thread and the User the
    // claim acts for.
    let in_scope = child.chat == task.group
        && child.thread_id.unwrap_or(child.message) == task.thread
        && chain.acting().is_none_or(|acting| child.acting == acting);
    if !in_scope {
        return Ok(DeliveryDecision::Wait);
    }
    // R-b: a delivery is queued only when the binding Run is terminal. A
    // working or waiting binding reads its own results at its next step.
    let bound = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&binding).map(|run| run.status)
    };
    let bound = match bound {
        Some(status) => Some(status),
        None => plane
            .store
            .reader()
            .run_by_id(binding)
            .await
            .map_err(store_error)?
            .map(|run| run.status),
    };
    // Only a successful binding hands the claim to a delivery. A failed or
    // stopped one ends the Task through the reactor instead.
    if bound != Some(neha::record::RunStatus::Succeeded) {
        return Ok(DeliveryDecision::Wait);
    }
    let mut snapshot = crate::board::snapshot(
        plane.store.backend(),
        &plane.state,
        &task,
        &crate::board::Batch::default(),
        &std::collections::HashMap::new(),
    )
    .await
    .map_err(|error| ApiError::internal(error.to_string()))?;
    // A participant that waits for a person keeps the claim parked; no
    // delivery Run may start over that wait.
    if snapshot.waiting || snapshot.undelivered == 0 {
        return Ok(DeliveryDecision::Wait);
    }
    let limit = plane.automation.limits.max_subagent_deliveries;
    let spent = {
        let thread = {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.run_thread_id(child)
        };
        let context = plane
            .store
            .reader()
            .delivery_context(neha_record_sql::store::read::DeliveryContextQuery {
                bot,
                chat: child.chat,
                acting: child.acting,
                thread,
                since: chain.claim_start(),
                include_budget: true,
                claim_deliveries_only: true,
            })
            .await
            .map_err(store_error)?;
        context.deliveries_since_user >= u64::from(limit)
    };
    if spent {
        snapshot.budget_exhausted = Some(limit);
        let steps = crate::board::continuation_steps(&snapshot);
        let mut drafts = crate::board::continuation_drafts(&task, &steps, snapshot.honest_writable)
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if drafts.is_empty() {
            return Ok(DeliveryDecision::Wait);
        }
        if steps.iter().any(|step| {
            matches!(
                step,
                crate::board::Step::Settle {
                    state: TaskState::Failed,
                    ..
                }
            )
        }) {
            let ending_ids: Vec<Id> = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                snapshot.chain.ending_runs(&state)
            };
            let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
                &plane.store.reader(),
                &plane.state,
                &ending_ids,
            )
            .await
            .map_err(store_error)?;
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            drafts.extend(claim_cascade_drafts(
                &state,
                &snapshot.chain,
                &pending_approvals,
            ));
        }
        let appended = plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                format!("board.task.budget:{}", child.id),
                drafts,
            ))
            .await
            .map_err(store_error)?;
        if !appended.existing {
            crate::commands::cleanup::release_ended_runs(&plane.runs, &appended.events);
        }
        return Ok(DeliveryDecision::Settled { chat: task.group });
    }
    Ok(DeliveryDecision::Continue { parent: binding })
}

/// Decides whether an ending main Run bound to a Board Task still has an
/// active claim child or an undelivered claim child result.
///
/// The caller holds the Bot's `gate`, so this takes no `admit` or `gate` lock.
pub(crate) async fn has_pending_claim_work_locked(
    plane: &crate::commands::plane::CommandPlane,
    run: Id,
) -> Result<bool, ApiError> {
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(view) = state.runs.get(&run) else {
            return Ok(false);
        };
        if view.subagent.is_some() {
            return Ok(false);
        }
    }
    let Some(task) = plane
        .store
        .reader()
        .task_for_active_run(run)
        .await
        .map_err(store_error)?
    else {
        return Ok(false);
    };
    let chain = neha_record::state::task_chain::resolve(&plane.store.reader(), &plane.state, &task)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if chain.children.iter().any(|child| {
            state
                .runs
                .get(child)
                .is_some_and(|child| child.status.is_active())
        }) {
            return Ok(true);
        }
    }
    let (Some(bot), Some(acting)) = (task.claimed_by, chain.acting()) else {
        return Ok(false);
    };
    let pending = plane
        .store
        .reader()
        .pending_deliveries(neha_record::store::read::PendingDeliveryQuery {
            bot,
            chat: Some(task.group),
            acting: Some(acting),
            cancelled: false,
        })
        .await
        .map_err(store_error)?;
    Ok(pending.iter().any(|child| {
        !child.delivered
            && child
                .subagent_parent
                .is_some_and(|parent| chain.is_claim(parent))
    }))
}

/// Verifies where a Run's authorizing User request Message lives.
///
/// - For `BoardTask`: fails closed with
///   [`neha_bot::ports::RunOriginMessage::Unverifiable`] whenever the bound
///   Task is missing or its group/root no longer matches
///   `(check.chat, check.anchor_message)`.
/// - For `ProcessEvent`: checks the Run's active Task (falling back to
///   `check.parent_run`) and inherits its verified origin when the Task is
///   bound in `(check.chat, check.thread)`; otherwise returns
///   [`neha_bot::ports::RunOriginMessage::Direct`] with `check.anchor_message`
///   so unbound wakes (such as 1:1 Chat wakes) fall through to the ordinary
///   Message author check.
pub(crate) async fn verify_run_origin_message(
    plane: &crate::commands::plane::CommandPlane,
    check: neha_bot::ports::RunOriginCheck,
) -> Result<neha_bot::ports::RunOriginMessage, ApiError> {
    let reader = plane.store.reader();
    match check.origin {
        neha::record::RunOrigin::BoardTask => {
            let Some(task) = reader
                .task_for_active_run(check.run)
                .await
                .map_err(store_error)?
            else {
                return Ok(neha_bot::ports::RunOriginMessage::Unverifiable);
            };
            // The Run must still be anchored at this Task's own root Message; a
            // stale or moved binding never authorizes the Task's text.
            if task.group != check.chat || task.root_message != check.anchor_message {
                return Ok(neha_bot::ports::RunOriginMessage::Unverifiable);
            }
            let origin_message = reader
                .task_created_origin(task.task)
                .await
                .map_err(store_error)?
                .and_then(|origin| origin.origin_message);
            Ok(match origin_message {
                Some(origin_id) => neha_bot::ports::RunOriginMessage::Override(origin_id),
                None => neha_bot::ports::RunOriginMessage::Direct(task.root_message),
            })
        }
        neha::record::RunOrigin::ProcessEvent => {
            let task = match reader
                .task_for_active_run(check.run)
                .await
                .map_err(store_error)?
            {
                Some(task) => Some(task),
                None => match check.parent_run {
                    Some(parent) => reader
                        .task_for_active_run(parent)
                        .await
                        .map_err(store_error)?,
                    None => None,
                },
            };
            match task {
                Some(task)
                    if neha_record::state::task_chain::is_bound_task(&task)
                        && task.group == check.chat
                        && task.thread == check.thread =>
                {
                    let origin_message = reader
                        .task_created_origin(task.task)
                        .await
                        .map_err(store_error)?
                        .and_then(|origin| origin.origin_message);
                    Ok(match origin_message {
                        Some(origin_id) => neha_bot::ports::RunOriginMessage::Override(origin_id),
                        None => neha_bot::ports::RunOriginMessage::Direct(task.root_message),
                    })
                }
                _ => Ok(neha_bot::ports::RunOriginMessage::Direct(
                    check.anchor_message,
                )),
            }
        }
        _ => Ok(neha_bot::ports::RunOriginMessage::Direct(
            check.anchor_message,
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use neha::id::Id;
    use neha::record::{
        Author, Event, EventKind, GroupMemberRef, GroupRole, RunOrigin, RunStatus, TaskState,
    };
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha_record::state::{GroupMemberView, GroupView, RunView, State, TaskView};
    use serde_json::json;

    use super::{
        DeliveryDecision, claim_cascade_drafts_except, delivery_for_orphan, excluded_claim_runs,
    };

    struct TestRunSpec {
        run_id: Id,
        bot: Id,
        chat: Id,
        acting: Id,
        message: Id,
        origin: RunOrigin,
        status: RunStatus,
        thread_id: Option<Id>,
        subagent: Option<Id>,
        subagent_parent: Option<Id>,
    }

    fn seed_bot(state: &mut State, seq: &mut i64, owner: Id, bot: Id) -> Id {
        let computer = Id::new();
        let chat = Id::new();
        *seq += 1;
        state
            .apply(&Event {
                seq: Seq::from_i64(*seq).unwrap(),
                kind: EventKind::ComputerCreated,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::User(owner),
                acting: None,
                command: None,
                data: json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/ws",
                    "sharing": "shared",
                }),
            })
            .unwrap();
        *seq += 1;
        state
            .apply(&Event {
                seq: Seq::from_i64(*seq).unwrap(),
                kind: EventKind::BotCreated,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::User(owner),
                acting: None,
                command: None,
                data: json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Bot",
                    "computer": computer,
                    "chat": chat,
                }),
            })
            .unwrap();
        computer
    }

    fn seed_group(state: &mut State, group: Id, owner: Id, bots: &[Id]) {
        state.groups.insert(
            group,
            GroupView {
                id: group,
                owner,
                name: "Work".to_owned(),
                description: None,
                created: Timestamp::UNIX_EPOCH,
                members: bots
                    .iter()
                    .map(|&bot| GroupMemberView {
                        member: GroupMemberRef::Bot { id: bot },
                        added_by: None,
                        role: GroupRole::Post,
                        subscription: None,
                    })
                    .collect(),
                everyone: None,
                status: Default::default(),
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                canvas: None,
                canvas_present: None,
                background: None,
                last_message_preview: None,

                has_archived_tasks: None,
            },
        );
    }

    fn apply_run(state: &mut State, seq: &mut i64, spec: TestRunSpec) -> RunView {
        *seq += 1;
        state
            .apply(&Event {
                seq: Seq::from_i64(*seq).unwrap(),
                kind: EventKind::RunQueued,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(spec.bot),
                acting: Some(spec.acting),
                command: None,
                data: json!({
                    "run": spec.run_id,
                    "chat": spec.chat,
                    "bot": spec.bot,
                    "command": Id::new(),
                    "message": spec.message,
                    "settles_command": false,
                    "origin": spec.origin,
                    "subagent": spec.subagent,
                    "subagent_parent": spec.subagent_parent,
                }),
            })
            .unwrap();
        let computer = state.bots.get(&spec.bot).map(|bot| bot.computer);
        let view = state.runs.get_mut(&spec.run_id).unwrap();
        view.status = spec.status;
        view.computer = computer;
        view.thread_id = spec.thread_id;
        view.clone()
    }

    fn make_task(group: Id, thread: Id, owner: Id, bot: Id, active_run: Id) -> TaskView {
        TaskView {
            task: Id::new(),
            group,
            title: None,
            root_message: thread,
            origin_message: None,
            external_taint: None,
            thread,
            owner,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: TaskState::Claimed,
            claimed_by: Some(bot),
            active_run: Some(active_run),
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::from_i64(1).unwrap(),
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        }
    }

    #[test]
    fn a_result_whose_parent_the_record_lost_never_reads_as_ordinary() {
        let excluded = vec![Id::new()];
        // A child whose parent row is gone may belong to a cancelled claim, so
        // the ended Task neither wakes nor queues it.
        assert!(matches!(
            delivery_for_orphan(None, excluded.clone()),
            DeliveryDecision::Wait
        ));
        assert!(
            matches!(
                delivery_for_orphan(Some(true), excluded.clone()),
                DeliveryDecision::Wait
            ),
            "a child of the claim stays unread"
        );
        assert_eq!(
            delivery_for_orphan(Some(false), excluded.clone()),
            DeliveryDecision::Ordinary {
                excluded_runs: excluded
            },
            "a child of an ordinary Run wakes like any result while keeping excluded claim runs"
        );
    }

    #[test]
    fn excluded_claim_runs_selects_only_active_main_claim_or_board_runs_in_same_lane() {
        let mut state = State::default();
        let mut seq = 0;
        let bot = Id::new();
        let other_bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let thread = Id::new();
        let other_thread = Id::new();
        seed_bot(&mut state, &mut seq, acting, bot);
        seed_bot(&mut state, &mut seq, acting, other_bot);
        seed_group(&mut state, chat, acting, &[bot, other_bot]);

        let claim_root = Id::new();
        let claim_child_main = Id::new();
        let board_origin = Id::new();
        let ordinary_user = Id::new();
        let subagent_run = Id::new();
        let terminal_claim = Id::new();
        let wrong_thread = Id::new();
        let wrong_bot = Id::new();

        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: claim_root,
                bot,
                chat,
                acting,
                message: thread,
                origin: RunOrigin::BoardTask,
                status: RunStatus::Running,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: None,
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: claim_child_main,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::SubagentDelivery,
                status: RunStatus::Queued,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: Some(claim_root),
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: board_origin,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::BoardTask,
                status: RunStatus::Waiting,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: None,
            },
        );
        // Should NOT be excluded: ordinary User run, subagent, terminal run, other thread, other bot.
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: ordinary_user,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::User,
                status: RunStatus::Running,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: None,
            },
        );
        let child = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: subagent_run,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::BoardTask,
                status: RunStatus::Running,
                thread_id: Some(thread),
                subagent: Some(Id::new()),
                subagent_parent: Some(claim_root),
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: terminal_claim,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::BoardTask,
                status: RunStatus::Succeeded,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: None,
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: wrong_thread,
                bot,
                chat,
                acting,
                message: other_thread,
                origin: RunOrigin::BoardTask,
                status: RunStatus::Running,
                thread_id: Some(other_thread),
                subagent: None,
                subagent_parent: None,
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: wrong_bot,
                bot: other_bot,
                chat,
                acting,
                message: thread,
                origin: RunOrigin::BoardTask,
                status: RunStatus::Running,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: None,
            },
        );

        let task = make_task(chat, thread, acting, bot, claim_root);
        let chain = state.task_chain(&task);

        let mut expected = vec![claim_root, claim_child_main, board_origin];
        expected.sort_unstable();
        assert_eq!(excluded_claim_runs(&state, bot, &child, &chain), expected);
    }

    #[test]
    fn claim_cascade_drafts_except_leaves_skipped_runs_running_and_cancels_others_with_approvals() {
        let mut state = State::default();
        let mut seq = 0;
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let thread = Id::new();

        let claim_root = Id::new();
        let active_child = Id::new();
        let finished_child = Id::new();
        let computer = seed_bot(&mut state, &mut seq, acting, bot);
        seed_group(&mut state, chat, acting, &[bot]);

        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: claim_root,
                bot,
                chat,
                acting,
                message: thread,
                origin: RunOrigin::BoardTask,
                status: RunStatus::Running,
                thread_id: Some(thread),
                subagent: None,
                subagent_parent: None,
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: active_child,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::Subagent,
                status: RunStatus::Running,
                thread_id: Some(thread),
                subagent: Some(Id::new()),
                subagent_parent: Some(claim_root),
            },
        );
        let _ = apply_run(
            &mut state,
            &mut seq,
            TestRunSpec {
                run_id: finished_child,
                bot,
                chat,
                acting,
                message: Id::new(),
                origin: RunOrigin::Subagent,
                status: RunStatus::Succeeded,
                thread_id: Some(thread),
                subagent: Some(Id::new()),
                subagent_parent: Some(claim_root),
            },
        );

        let approval_id = Id::new();
        let mut replay = neha_record::state::ReplayState::default();
        replay.hot = state.clone();
        seq += 1;
        replay
            .apply(&Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind: EventKind::ApprovalRequested,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot),
                acting: Some(acting),
                command: None,
                data: json!({
                    "approval": approval_id,
                    "run": active_child,
                    "bot": bot,
                    "computer": computer,
                    "chat": chat,
                    "acting": acting,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-1",
                    "tool": "shell",
                    "arguments": {"command": "true"},
                    "summary": "run test",
                    "reason": "rule",
                    "cautions": [],
                }),
            })
            .unwrap();
        let approval_view = replay.approval(approval_id).unwrap().clone();
        state = replay.hot;
        let pending_approvals = HashMap::from([(active_child, approval_view)]);

        let task = make_task(chat, thread, acting, bot, claim_root);
        let chain = state.task_chain(&task);

        // Skip `claim_root`: only `active_child` (and its pending approval) should be stopped.
        let skip = HashSet::from([claim_root]);
        let drafts = claim_cascade_drafts_except(&state, &chain, &skip, &pending_approvals);

        let stopped_runs: Vec<Id> = drafts
            .iter()
            .filter(|draft| draft.kind == EventKind::RunFinished)
            .map(|draft| serde_json::from_value::<Id>(draft.data["run"].clone()).unwrap())
            .collect();
        assert_eq!(stopped_runs, vec![active_child]);
        assert!(
            drafts
                .iter()
                .any(|draft| draft.kind == EventKind::ApprovalExpired
                    && draft.data["approval"] == json!(approval_id)),
            "stopping a waiting child also expires its pending approval"
        );
    }
}
