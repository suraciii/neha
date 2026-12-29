//! Board access rules and commit-time Task lifecycle derivation.
//!
//! The Board record and its events are not the only place a Board's readers
//! are decided: the live projection, a full-State catch-up, and the command
//! path all ask the same question. This module owns that question once, along
//! with the single commit-time policy reactor that derives `TaskStateChanged`
//! events from Run lifecycle events without Bot, Vault, or Screen modules
//! depending on Board.

mod continuation;
mod reactor;

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::TaskState;

use neha_record::state::{BoardView, State, StateAccess as _};
use neha_record_sql::store::{AppendRequest, ProjectedStore, StoreError};

pub(crate) use continuation::{
    Batch, Step, drafts as continuation_drafts, is_bound, snapshot, steps as continuation_steps,
};
#[cfg(test)]
pub(crate) use continuation::{Snapshot, stays_blocked};
pub(crate) use reactor::commit_reactor;
#[cfg(test)]
pub(crate) use reactor::derive_task_transitions;
pub(crate) use reactor::{cascade_drafts, cascade_drafts_except};

/// Re-evaluates any bound Board Tasks in `(chat, thread)` outside a Run event
/// batch (for example when a `notify_on_exit` background process is removed by
/// a cascade or its terminal wake is refused).
pub(crate) async fn settle_thread_tasks(
    store: &ProjectedStore,
    chat: Id,
    thread: Id,
) -> Result<bool, StoreError> {
    let threaded = {
        let shared = store.shared_state();
        let state = shared
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        state.is_threaded_container(chat)
    };
    if !threaded {
        return Ok(false);
    }
    let tasks = store.reader().tasks_for_threads(&[(chat, thread)]).await?;
    let mut completed_any = false;
    let mut transitioned = HashSet::new();
    let mut completed = HashSet::new();
    for task in tasks {
        if !is_bound(task.state) || transitioned.contains(&task.task) {
            continue;
        }
        let snap = snapshot(
            store.backend(),
            &store.shared_state(),
            &task,
            &Batch::default(),
            &HashMap::new(),
        )
        .await?;
        let steps = continuation_steps(&snap);
        if steps.is_empty() {
            continue;
        }
        transitioned.insert(task.task);
        let mut drafts = continuation_drafts(&task, &steps)?;
        if steps.iter().any(|step| {
            matches!(
                step,
                Step::Settle {
                    state: TaskState::Completed,
                    ..
                }
            )
        }) {
            completed_any = true;
            completed.insert(task.task);
            if let Some(bot) = task.claimed_by {
                drafts.extend(
                    reactor::ready_dependents(
                        store.backend(),
                        &task,
                        bot,
                        &mut transitioned,
                        &completed,
                    )
                    .await?,
                );
            }
        }
        if steps.iter().any(|step| matches!(step, Step::Settle { .. })) {
            let shared = store.shared_state();
            let ending_ids: Vec<Id> = {
                let state = shared
                    .read()
                    .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
                snap.chain.ending_runs(&state)
            };
            let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
                &store.reader(),
                &shared,
                &ending_ids,
            )
            .await?;
            let state = shared
                .read()
                .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
            drafts.extend(cascade_drafts(&state, &snap.chain, &pending_approvals));
        }
        if drafts.is_empty() {
            continue;
        }
        store
            .append(AppendRequest::new(
                Id::new(),
                format!("board.task.background_settle:{}", task.task),
                drafts,
            ))
            .await?;
    }
    Ok(completed_any)
}

/// Returns whether `account` may read `board`.
///
/// Only legacy attached Boards admit Admins and readers of an attached Group
/// without a Board Grant.
pub(crate) fn readable(state: &State, board: &BoardView, account: Id, administers: bool) -> bool {
    state.board_readable(board, account, administers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::GroupRole;
    use neha::time::Timestamp;

    use neha_record::state::{GroupView, State};

    fn board(state: &mut State, owner: Id, reader: Option<Id>) -> Id {
        let id = Id::new();
        state.boards.insert(
            id,
            BoardView {
                description: None,
                board: id,
                owner,
                name: "Board".to_owned(),
                claimants: Vec::new(),
                tags: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                standalone: false,
                members: Vec::new(),
                everyone: None,
                archived: false,
                canvas: None,
                canvas_present: None,
                deleted_bots: Vec::new(),
            },
        );
        if let Some(reader) = reader {
            let group = Id::new();
            state.groups.insert(
                group,
                GroupView {
                    description: None,
                    id: group,
                    owner,
                    name: "Team".to_owned(),
                    created: Timestamp::UNIX_EPOCH,
                    members: vec![neha_record::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: reader },
                        added_by: None,
                        role: GroupRole::Read,
                        subscription: None,
                    }],
                    everyone: None,
                    status: neha_record::state::ChatStatus::Idle,
                    active_runs: Vec::new(),
                    deleted_bots: Vec::new(),
                    board_id: Some(id),
                    archived: false,
                    background: None,
                    canvas: None,
                    canvas_present: None,
                    last_message_preview: None,
                },
            );
        }
        id
    }

    #[test]
    fn a_legacy_board_is_read_by_its_owner_an_admin_or_a_group_reader() {
        let mut state = State::default();
        let owner = Id::new();
        let admin = Id::new();
        let reader = Id::new();
        let stranger = Id::new();
        let attached = board(&mut state, owner, Some(reader));
        let attached_view = state.boards.get(&attached).expect("the Board");

        assert!(readable(&state, attached_view, owner, false));
        assert!(readable(&state, attached_view, admin, true));
        assert!(readable(&state, attached_view, reader, false));
        assert!(!readable(&state, attached_view, stranger, false));

        let ungrouped = board(&mut state, owner, None);
        let ungrouped_view = state.boards.get(&ungrouped).expect("the Board");
        assert!(!readable(&state, ungrouped_view, reader, false));
    }

    #[test]
    fn a_standalone_board_requires_its_own_grants_even_for_admins() {
        let mut state = State::default();
        let (admin, reader, group_reader) = (Id::new(), Id::new(), Id::new());
        let id = board(&mut state, Id::new(), Some(group_reader));
        let view = state.boards.get_mut(&id).unwrap();
        view.standalone = true;
        view.members.push(neha_record::state::GroupMemberView {
            member: neha::record::GroupMemberRef::User { id: reader },
            added_by: None,
            role: GroupRole::Read,
            subscription: None,
        });
        let view = &state.boards[&id];
        assert!(!readable(&state, view, admin, true));
        assert!(!readable(&state, view, group_reader, false));
        assert!(readable(&state, view, reader, false));
    }
}
