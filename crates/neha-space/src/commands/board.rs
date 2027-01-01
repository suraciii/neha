//! Board and Task commands.
//!
//! A Task belongs to a Group and one of its Threads. The Board scheduler picks
//! one idle Bot for a ready Task; the record keeps the claim and the Run
//! together so a replay never starts two Runs for one Task.

use neha::id::Id;
use neha::record::{
    Author, BoardArchived, BoardCanvasSaved, BoardCreated, BoardDeleted, BoardGrantRevoked,
    BoardGrantSet, BoardUpdated, EventDraft, EventKind, FileDeleted, GroupMemberRef,
    GroupPrincipal, GroupRole, TaskCreated, TaskState, TaskStateChanged, TaskTransitionSource,
    TaskUpdated,
};
use neha_space_api::responses::{BoardResult, TaskCreateResult, TaskStateResult, TaskUpdateResult};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{BoardView, CanvasView, HasGrants, State, StateAccess, TaskView};

use super::{
    BoardEnv, CommandEnvelope, Outcome, append, json_error, read, recorded_outcome, replay_owned,
    store_error,
};
use crate::commands::authority::group_read;

mod archive;
mod boards;
mod bot_ops;
mod delivery;
mod schedule;
mod tasks;

// The surface this module offered before its split: `commands`, the Bot ports,
// and the command tests reach these through `board`.
pub(crate) use self::archive::{
    archive_blocker, require_thread_archive_writable, task_archive, task_archive_completed,
    thread_archive,
};
pub(crate) use self::boards::{
    BoardCreateInput, board_archive, board_canvas_save, board_create, board_delete,
    board_file_delete, board_grant, board_grant_landing, board_update, stop_container_and_append,
};
pub(super) use self::boards::{board_list, board_show};
pub(crate) use self::bot_ops::{
    ThreadLiveSummary, apply_thread_live_fields, attach_from_bot, complete_from_bot,
    create_from_bot, list_from_bot, list_tasks_with_live_from_bot, plan_from_bot,
    set_state_from_bot, settle_from_bot, task_write_approval,
};
pub(crate) use self::delivery::{
    DeliveryDecision, claim_cascade_drafts, delivery_decision_locked,
    has_pending_claim_work_locked, resolve_claim, verify_run_origin_message,
};
#[cfg(feature = "test-support")]
pub(crate) use self::schedule::fail_board_schedule_for_test;
pub(crate) use self::schedule::{
    queue_draft_alignment_run, schedule_container, schedule_for_bot, schedule_freed_bots,
    schedule_ready_containers,
};
pub(crate) use self::tasks::{TaskCreateOptions, task_create, task_create_from_bot};
pub(super) use self::tasks::{
    task_cancel, task_complete, task_list, task_promote, task_reopen, task_set_state, task_show,
    task_update,
};

// The parts the submodules share with each other.
#[allow(unused_imports)]
pub(crate) use self::delivery::claim_cascade_drafts_except;
#[allow(unused_imports)]
pub(crate) use self::delivery::claim_unreadable;
use self::schedule::{schedule_container_locked, schedule_ready};
use self::tasks::{TaskWriter, load_task, validate_task_assignee_reason};

fn group_post(state: &neha_record::state::State, group: Id, account: Id) -> Result<(), ApiError> {
    group_read(state, group, account)?;
    if state.container_archived(group) {
        let label = match state.container_kind(group) {
            Some(neha_record::state::ContainerKind::Group) => "the Group is archived",
            _ => "the Board is archived",
        };
        return Err(ApiError::conflict(label));
    }
    if !state
        .container_role(group, account)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    {
        return Err(ApiError::forbidden("the User cannot post in the Group"));
    }
    Ok(())
}

async fn tasks_for_groups_page(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: Vec<Id>,
    account: Id,
    after_task: Option<Id>,
    limit: Option<usize>,
    archived: neha::surface::ArchiveFilter,
) -> Result<Vec<TaskView>, ApiError> {
    let mut groups = groups;
    groups.sort_unstable();
    groups.dedup();
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        groups.retain(|group| {
            state.is_threaded_container(*group) && state.reads_container(*group, account)
        });
    }
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let mut tasks = store
        .reader()
        .tasks_page_filtered(&groups, after_task, limit, archived)
        .await
        .map_err(store_error)?;
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    tasks.retain(|task| state.reads_container(task.group, account));
    Ok(tasks)
}

async fn tasks_for_groups(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: Vec<Id>,
    account: Id,
) -> Result<Vec<TaskView>, ApiError> {
    let mut tasks = tasks_for_groups_page(
        store,
        state,
        groups,
        account,
        None,
        None,
        neha::surface::ArchiveFilter::Exclude,
    )
    .await?;
    tasks.sort_by_key(|task| (task.created, task.task));
    Ok(tasks)
}

/// Lists the Tasks one Group's Board shows, after checking read access.
async fn tasks_for_group(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    account: Id,
) -> Result<Vec<neha_record::state::TaskView>, ApiError> {
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        group_read(&state, group, account)?;
    }
    tasks_for_groups(store, state, vec![group], account).await
}

/// The capabilities a bot-side Board write needs from the Run it works.
pub(crate) struct BoardWrite<'a> {
    pub(crate) store: &'a neha_record_sql::store::ProjectedStore,
    pub(crate) state: neha_record::state::StateRef<'a>,
    pub(crate) groups: &'a crate::commands::GroupLocks,
    pub(crate) runs: &'a neha_bot::run::RunQueue,
    /// Admits the write before it reads the revision it changes.
    pub(crate) plane: &'a crate::commands::plane::CommandPlane,
}

/// The Run acting on a Board, and who answers for it.
#[derive(Clone, Copy)]
pub(crate) struct BoardRun {
    pub(crate) bot: Id,
    pub(crate) run: Id,
    pub(crate) acting: Id,
}

/// The Bot Run creating a Task through a tool, and the provenance it passes.
#[derive(Clone, Copy)]
pub(crate) struct BotTaskOrigin {
    /// The Bot that creates the Task; its event author is `Author::Bot(bot)`.
    pub(crate) bot: Id,
    /// The verified User Message the Task came from, when one names it.
    pub(crate) origin_message: Option<Id>,
    /// Whether the creating Run had read external content.
    pub(crate) external_taint: bool,
    /// The Conversation the creating Run was running in, used to scope
    /// forwarded `file_ids` strictly to that Conversation.
    pub(crate) source_chat: Option<Id>,
    /// Whether the write must still find the target unshared under the
    /// group lock: set for a cross-container `create_task` that entered
    /// without a matching shared-container approval card.
    pub(crate) require_unshared_target: bool,
}
