//! Space management Bot tools backed by the real command handlers.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{GroupMemberRef, GroupPrincipal, McpScope, RunStatus, SkillLibrary, TaskState};
use neha::surface::{BotCreate, BotUpdate, GroupCreate};
use neha_loop::tools::{
    BoardCanvasMode, BoardCanvasWriteArguments, CreateBoardArguments, ReadBoardArguments,
    RouteToBoardArguments, SpaceManagementCall, UpdateBoardArguments, is_space_management_read,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot::run::RunLog;
use crate::commands::plane::CommandPlane;
use crate::commands::responses::BoardOutputsResult;
use crate::error::ApiError;
use crate::state::{State, TaskView};

use crate::commands::viewed_computer;

/// Serves one management call after rechecking the Run's current authority.
///
/// A write holds the management lock from the check to its last event. Taking
/// the capability away takes the same lock, so a write that passed the check
/// under the old answer cannot land after the new one.
pub(crate) async fn tool(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    serve(plane, log, action, call)
        .await
        .map_err(sanitise_management_error)
}

/// Serves the call, after which the boundary hides names a handler refused.
async fn serve(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    if is_space_management_read(tool_name(&call)) {
        return read(plane, log, action, call).await;
    }
    let _management = plane.locks.management().await;
    check_authority(log)?;
    let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
    let fingerprint = tool_fingerprint(&call);
    let account = plane.acting_account(log.acting)?;
    let mut context = plane.context(action);
    // The handler is called under the lock this tool already holds.
    context.management_held = true;
    // Every write below passes the same first-layer admission as the command
    // surface; the dispatched action already checked the acting Member.
    crate::commands::admit_write_gate(&context, log.acting, true, false).await?;
    let (result, queued) = match call {
        SpaceManagementCall::CreateBot(arguments) => {
            let outcome = crate::bot::commands::bots::bot_create(
                &context,
                &account,
                command,
                fingerprint,
                BotCreate {
                    name: arguments.name,
                    computer: arguments.computer,
                    thinking: arguments.thinking,
                    model: arguments.model,
                    picture: None,
                    instructions: None,
                },
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            let outcome = crate::bot::commands::bots::bot_update(
                &context,
                &account,
                command,
                fingerprint,
                BotUpdate {
                    picture: None,
                    bot: arguments.bot,
                    computer: None,
                    name: arguments.name,
                    full_access: None,
                    full_access_consent: None,
                    grants: None,
                    grant_add: None,
                    read_grants: None,
                    read_grant_add: None,
                    read_grant_remove: None,
                    grant_remove: None,
                    model: arguments.model,
                    thinking: arguments.thinking,
                    reset_model: false,
                    reset_thinking: false,
                    response_mode: None,
                    manage_bots: None,
                    instructions: arguments.instructions,
                    clear_instructions: arguments.clear_instructions,
                },
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::DeleteBot { bot } => {
            if bot == log.bot {
                return Err(ApiError::invalid_argument(
                    "a Bot cannot delete the Bot running this call",
                ));
            }
            let outcome = crate::bot::commands::bots::bot_delete(
                &context,
                &account,
                command,
                fingerprint,
                bot,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::CreateGroup(arguments) => {
            let outcome = crate::commands::group_create(
                &context,
                &account,
                command,
                fingerprint,
                GroupCreate {
                    name: arguments.name,
                    users: arguments.users,
                    bots: arguments.bots,
                    public: arguments.public,
                },
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::AddGroupMember(arguments) => {
            let outcome = crate::commands::group_member_add(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.member,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::RemoveGroupMember(arguments) => {
            let outcome = crate::commands::group_member_remove(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.member,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::SetGroupGrant(arguments) => {
            let outcome = crate::commands::group_grant_set(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.principal,
                arguments.role,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::RevokeGroupGrant(arguments) => {
            let outcome = crate::commands::group_grant_revoke(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.principal,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::SubscribeGroupBot(arguments) => {
            let outcome = crate::commands::group_bot_subscribe(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.bot,
                arguments.subscription,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::CreateBoard(arguments) => {
            let (result, queued) =
                create_board(&context, &account, action, &fingerprint, arguments).await?;
            // The composite answer is recorded under the action's own command
            // so a restart between the writes and the loop's result replays it.
            record_composite(plane, command, &fingerprint, &result).await?;
            (result, queued)
        }
        SpaceManagementCall::UpdateBoard(arguments) => {
            let (result, queued) =
                update_board(&context, &account, action, &fingerprint, arguments).await?;
            record_composite(plane, command, &fingerprint, &result).await?;
            (result, queued)
        }
        SpaceManagementCall::DeleteBoard { board } => {
            let outcome = crate::commands::board_delete(
                &context,
                &account,
                step_command(action, "delete"),
                fingerprint.clone(),
                board,
            )
            .await?;
            let result = json!({"board": board, "deleted": true});
            record_composite(plane, command, &fingerprint, &result).await?;
            (result, outcome.queued)
        }
        SpaceManagementCall::RouteToBoard(arguments) => {
            let (result, queued) =
                route_to_board(&context, &account, action, &fingerprint, arguments).await?;
            record_composite(plane, command, &fingerprint, &result).await?;
            (result, queued)
        }
        SpaceManagementCall::ListBots
        | SpaceManagementCall::ListComputers
        | SpaceManagementCall::ListGroups
        | SpaceManagementCall::ListBoards
        | SpaceManagementCall::ReadBoard(_)
        | SpaceManagementCall::ListCapabilities => {
            return Err(ApiError::internal(
                "a read call reached the write dispatcher",
            ));
        }
    };
    // The caller wakes every queue a handler scheduled.
    for bot in queued {
        plane.runs.enqueue_deps(log.deps, bot);
    }
    Ok(result)
}

/// Returns the identifier of one step inside a multi-step management write.
///
/// The action's own command records the composite answer; each step names a
/// place inside it, so a replay after a restart rewrites nothing.
fn step_command(action: Id, label: &str) -> Id {
    Id::from_deterministic(
        0,
        &[b"space-tool", action.as_uuid().as_bytes(), label.as_bytes()],
    )
}

/// Builds the envelope one step of a management write runs with.
fn envelope<'a>(
    context: &'a crate::commands::CommandContext<'a>,
    account: &'a crate::identity::Account,
    command: Id,
    fingerprint: &str,
) -> crate::commands::CommandEnvelope<'a> {
    crate::commands::CommandEnvelope {
        context,
        account,
        command_id: command,
        fingerprint: fingerprint.to_owned(),
    }
}

/// Records the answer of a multi-step management write under its action.
async fn record_composite(
    plane: &CommandPlane,
    command: Id,
    fingerprint: &str,
    result: &Value,
) -> Result<(), ApiError> {
    plane
        .store
        .record_command_result(command, fingerprint, result.clone())
        .await
        .map_err(crate::commands::store_error)
}

/// Creates a Board with its initial Canvas and Tasks.
async fn create_board(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    action: Id,
    fingerprint: &str,
    arguments: CreateBoardArguments,
) -> Result<(Value, Vec<Id>), ApiError> {
    let CreateBoardArguments {
        name,
        users,
        bots,
        claimants,
        tags,
        public,
        canvas,
        tasks,
    } = arguments;
    // A claimant claims a Task only while it holds Board Post, so every
    // claimant becomes a Board Bot unless the call already named it.
    let mut members = bots;
    for claimant in &claimants {
        if !members.contains(claimant) {
            members.push(*claimant);
        }
    }
    let outcome = crate::commands::board_create(
        envelope(
            context,
            account,
            step_command(action, "create"),
            fingerprint,
        ),
        name.clone(),
        users,
        members,
        claimants.clone(),
        tags,
        public,
    )
    .await?;
    let board: Id = serde_json::from_value(outcome.result["board"].clone())
        .map_err(|_| ApiError::internal("the Board handler returned no Board"))?;
    let mut queued = outcome.queued;
    let mut documents = Vec::new();
    for (index, document) in canvas.into_iter().enumerate() {
        let outcome = crate::commands::board_canvas_save(
            envelope(
                context,
                account,
                step_command(action, &format!("canvas-{index}")),
                fingerprint,
            ),
            board,
            document.doc,
            0,
            document.content,
        )
        .await?;
        queued.extend(outcome.queued);
        documents.push(json!({
            "doc": outcome.result["doc"],
            "revision": outcome.result["revision"],
        }));
    }
    let mut created = Vec::new();
    for (index, task) in tasks.into_iter().enumerate() {
        let outcome = crate::commands::task_create(
            envelope(
                context,
                account,
                step_command(action, &format!("task-{index}")),
                fingerprint,
            ),
            board,
            task.text,
            task.assignee,
            task.tags,
            task.needs,
        )
        .await?;
        queued.extend(outcome.queued);
        created.push(json!({
            "task": outcome.result["task"],
            "message": outcome.result["message"],
            "state": outcome.result["state"],
        }));
    }
    Ok((
        json!({
            "board": board,
            "name": name,
            "archived": false,
            "claimants": claimants,
            "canvas": documents,
            "tasks": created,
        }),
        queued,
    ))
}

/// Changes one Board's fields, Grants, or archive state.
async fn update_board(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    action: Id,
    fingerprint: &str,
    arguments: UpdateBoardArguments,
) -> Result<(Value, Vec<Id>), ApiError> {
    let UpdateBoardArguments {
        board,
        name,
        claimants,
        tags,
        grants,
        revoke_grants,
        archived,
    } = arguments;
    let mut queued = Vec::new();
    let mut changed = Vec::new();
    if name.is_some() || claimants.is_some() || tags.is_some() {
        let outcome = crate::commands::board_update(
            envelope(
                context,
                account,
                step_command(action, "update"),
                fingerprint,
            ),
            board,
            name,
            claimants,
            tags,
        )
        .await?;
        queued.extend(outcome.queued);
        changed.push("fields");
    }
    for (index, grant) in grants.into_iter().enumerate() {
        let outcome = crate::commands::board_grant(
            envelope(
                context,
                account,
                step_command(action, &format!("grant-{index}")),
                fingerprint,
            ),
            board,
            grant.principal,
            Some(grant.role),
        )
        .await?;
        queued.extend(outcome.queued);
        changed.push("grants");
    }
    for (index, principal) in revoke_grants.into_iter().enumerate() {
        let outcome = crate::commands::board_grant(
            envelope(
                context,
                account,
                step_command(action, &format!("revoke-{index}")),
                fingerprint,
            ),
            board,
            principal,
            None,
        )
        .await?;
        queued.extend(outcome.queued);
        changed.push("grants");
    }
    if let Some(archived) = archived {
        let outcome = crate::commands::board_archive(
            envelope(
                context,
                account,
                step_command(action, "archive"),
                fingerprint,
            ),
            board,
            archived,
        )
        .await?;
        queued.extend(outcome.queued);
        changed.push("archived");
    }
    changed.sort_unstable();
    changed.dedup();
    Ok((
        json!({"board": board, "changed": changed, "archived": archived}),
        queued,
    ))
}

/// Adds one document or Task to one Board.
async fn route_to_board(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    action: Id,
    fingerprint: &str,
    arguments: RouteToBoardArguments,
) -> Result<(Value, Vec<Id>), ApiError> {
    let RouteToBoardArguments {
        board,
        canvas,
        task,
    } = arguments;
    match (canvas, task) {
        (Some(canvas), None) => {
            let (document, queued) =
                route_canvas(context, account, board, action, fingerprint, canvas).await?;
            Ok((json!({"board": board, "document": document}), queued))
        }
        (None, Some(task)) => {
            let outcome = crate::commands::task_create(
                envelope(context, account, step_command(action, "task"), fingerprint),
                board,
                task.text,
                task.assignee,
                task.tags,
                task.needs,
            )
            .await?;
            Ok((
                json!({
                    "board": board,
                    "task": outcome.result["task"],
                    "message": outcome.result["message"],
                    "state": outcome.result["state"],
                }),
                outcome.queued,
            ))
        }
        _ => Err(ApiError::invalid_argument(
            "a Board route names one Canvas document or one Task",
        )),
    }
}

/// Appends to or replaces one Board Canvas document.
///
/// An append reads the current text and saves the combination; a writer that
/// lands in between makes the save conflict, so the append reads again and
/// retries a bounded number of times instead of overwriting the other writer.
async fn route_canvas(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    board: Id,
    action: Id,
    fingerprint: &str,
    canvas: BoardCanvasWriteArguments,
) -> Result<(Value, Vec<Id>), ApiError> {
    let command = step_command(action, "canvas");
    for attempt in 0..3 {
        let (content, revision) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            // Read the document only for a Board the acting User may read, so
            // a revision in a refusal never describes an unreadable Board.
            state
                .reads_board(board, account.id)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            let current = state.board_canvas(board).and_then(|canvas_view| {
                canvas_view
                    .document_index(&canvas.doc)
                    .map(|index| &canvas_view.docs[index])
            });
            match canvas.mode {
                BoardCanvasMode::Append => {
                    let text = current.map_or("", |document| document.content.as_str());
                    let separator = if text.is_empty() || text.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    (
                        format!("{text}{separator}{}", canvas.content),
                        current.map_or(0, |document| document.revision),
                    )
                }
                BoardCanvasMode::Replace => match canvas.expected_revision {
                    Some(expected) => {
                        if let Some(document) = current
                            && document.revision != expected
                        {
                            return Err(ApiError::conflict(format!(
                                "the Canvas document is at revision {}, expected {expected}",
                                document.revision
                            )));
                        }
                        (canvas.content.clone(), expected)
                    }
                    None if current.is_some() => {
                        return Err(ApiError::invalid_argument(
                            "replacing an existing Canvas document needs expected_revision or mode append",
                        ));
                    }
                    None => (canvas.content.clone(), 0),
                },
            }
        };
        match crate::commands::board_canvas_save(
            envelope(context, account, command, fingerprint),
            board,
            canvas.doc.clone(),
            revision,
            content,
        )
        .await
        {
            Ok(outcome) => {
                return Ok((
                    json!({
                        "doc": outcome.result["doc"],
                        "revision": outcome.result["revision"],
                    }),
                    outcome.queued,
                ));
            }
            Err(error)
                if attempt < 2
                    && canvas.mode == BoardCanvasMode::Append
                    && error.code() == neha::error::ErrorCode::Conflict
                    && error.message().contains("revision") =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(ApiError::conflict(
        "the Canvas document changed while the note was appended; try again",
    ))
}

/// Fails unless the Run still manages the acting User's Space.
fn check_authority(log: &RunLog<'_>) -> Result<(), ApiError> {
    let state = log
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    check_authority_state(&state, log)
}

fn check_authority_state(state: &State, log: &RunLog<'_>) -> Result<(), ApiError> {
    let run = state
        .runs
        .get(&log.run)
        .ok_or_else(|| ApiError::internal("the run is gone"))?;
    if run.bot != log.bot || run.acting != log.acting || !state.manages_space(run.bot, run.acting) {
        return Err(ApiError::forbidden(
            "this Run cannot manage the acting User's Space",
        ));
    }
    Ok(())
}

/// Returns the digest of one management call, stable across a replay.
pub(crate) fn tool_fingerprint(call: &SpaceManagementCall) -> String {
    let bytes = serde_json::to_vec(call).unwrap_or_default();
    let digest = Sha256::digest(bytes);
    format!("v1:{}", URL_SAFE_NO_PAD.encode(digest))
}

/// Returns a refusal that names no object the acting User cannot read.
///
/// A handler's access error names the Bot it refused (`<User> cannot use
/// <Bot> yet`). The Model reads this result, so the name stays inside the
/// Space's own UI and never reaches a management Run.
fn sanitise_management_error(error: ApiError) -> ApiError {
    if error.message().contains(" cannot use ") {
        ApiError::forbidden("a Bot this call names is not available to the acting User")
    } else {
        error
    }
}

fn tool_name(call: &SpaceManagementCall) -> &'static str {
    match call {
        SpaceManagementCall::ListBots => neha_loop::tools::SPACE_LIST_BOTS,
        SpaceManagementCall::ListComputers => neha_loop::tools::SPACE_LIST_COMPUTERS,
        SpaceManagementCall::ListGroups => neha_loop::tools::SPACE_LIST_GROUPS,
        SpaceManagementCall::ListBoards => neha_loop::tools::SPACE_LIST_BOARDS,
        SpaceManagementCall::ReadBoard(_) => neha_loop::tools::SPACE_READ_BOARD,
        SpaceManagementCall::ListCapabilities => neha_loop::tools::SPACE_LIST_CAPABILITIES,
        SpaceManagementCall::CreateBot(_) => neha_loop::tools::SPACE_CREATE_BOT,
        SpaceManagementCall::UpdateBot(_) => neha_loop::tools::SPACE_UPDATE_BOT,
        SpaceManagementCall::DeleteBot { .. } => neha_loop::tools::SPACE_DELETE_BOT,
        SpaceManagementCall::CreateGroup(_) => neha_loop::tools::SPACE_CREATE_GROUP,
        SpaceManagementCall::AddGroupMember(_) => neha_loop::tools::SPACE_ADD_GROUP_MEMBER,
        SpaceManagementCall::RemoveGroupMember(_) => neha_loop::tools::SPACE_REMOVE_GROUP_MEMBER,
        SpaceManagementCall::SetGroupGrant(_) => neha_loop::tools::SPACE_SET_GROUP_GRANT,
        SpaceManagementCall::RevokeGroupGrant(_) => neha_loop::tools::SPACE_REVOKE_GROUP_GRANT,
        SpaceManagementCall::SubscribeGroupBot(_) => neha_loop::tools::SPACE_SUBSCRIBE_GROUP_BOT,
        SpaceManagementCall::CreateBoard(_) => neha_loop::tools::SPACE_CREATE_BOARD,
        SpaceManagementCall::UpdateBoard(_) => neha_loop::tools::SPACE_UPDATE_BOARD,
        SpaceManagementCall::DeleteBoard { .. } => neha_loop::tools::SPACE_DELETE_BOARD,
        SpaceManagementCall::RouteToBoard(_) => neha_loop::tools::SPACE_ROUTE_TO_BOARD,
    }
}

async fn read(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    match call {
        SpaceManagementCall::ListBots => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            // The check and the answer read the same snapshot.
            check_authority_state(&state, log)?;
            Ok(json!({"bots": list_bots(&state, plane, log.acting)}))
        }
        SpaceManagementCall::ListComputers => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            Ok(json!({"computers": list_computers(&state, plane, log.acting)}))
        }
        SpaceManagementCall::ListGroups => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            Ok(json!({
                "groups": state
                    .group_order
                    .iter()
                    .filter_map(|group| state.reads_group(*group, log.acting))
                    .cloned()
                    .collect::<Vec<_>>()
            }))
        }
        SpaceManagementCall::ListBoards => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            Ok(list_boards(&state, log.acting))
        }
        SpaceManagementCall::ReadBoard(arguments) => {
            read_board(plane, log, action, arguments).await
        }
        SpaceManagementCall::ListCapabilities => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            Ok(list_capabilities(&state, log))
        }
        _ => Err(ApiError::internal(
            "a write call reached the read dispatcher",
        )),
    }
}

/// The most Boards one list answers with.
const MAX_LISTED_BOARDS: usize = 100;
/// The most Tasks one Board read answers with.
const MAX_BOARD_TASKS: usize = 50;
/// The most recent Outputs one Board read answers with.
const MAX_BOARD_OUTPUTS: usize = 5;

/// The Task counts one Board row carries.
#[derive(Clone, Default)]
struct BoardTaskCounts {
    total: u32,
    waiting: u32,
    ready: u32,
    claimed: u32,
    blocked: u32,
    completed: u32,
    failed: u32,
    canceled: u32,
}

impl BoardTaskCounts {
    fn add(&mut self, state: TaskState) {
        self.total += 1;
        match state {
            TaskState::Waiting => self.waiting += 1,
            TaskState::Ready => self.ready += 1,
            TaskState::Claimed => self.claimed += 1,
            TaskState::Blocked => self.blocked += 1,
            TaskState::Completed => self.completed += 1,
            TaskState::Failed => self.failed += 1,
            TaskState::Canceled => self.canceled += 1,
        }
    }

    fn json(&self) -> Value {
        json!({
            "total": self.total,
            "blocked": self.blocked,
            "by_state": {
                "waiting": self.waiting,
                "ready": self.ready,
                "claimed": self.claimed,
                "blocked": self.blocked,
                "completed": self.completed,
                "failed": self.failed,
                "canceled": self.canceled,
            },
        })
    }
}

fn list_boards(state: &State, acting: Id) -> Value {
    let mut boards = state
        .boards
        .values()
        .filter(|board| state.reads_board(board.board, acting).is_some())
        .collect::<Vec<_>>();
    boards.sort_by_key(|board| (board.archived, board.created, board.board));
    let truncated = boards.len() > MAX_LISTED_BOARDS;
    boards.truncate(MAX_LISTED_BOARDS);
    let mut counts = std::collections::HashMap::<Id, BoardTaskCounts>::new();
    for task in state.tasks.values() {
        counts.entry(task.group).or_default().add(task.state);
    }
    let rows = boards
        .into_iter()
        .map(|board| {
            let counts = counts.get(&board.board).cloned().unwrap_or_default();
            json!({
                "board": board.board,
                "name": board.name,
                "owner": board.owner,
                "archived": board.archived,
                "created": board.created,
                "tasks": counts.json(),
                "claimants": board.claimants.iter().map(|bot| bot_ref(state, acting, *bot)).collect::<Vec<_>>(),
                "canvas_documents": state.board_canvas(board.board).map_or(0, |canvas| canvas.docs.len()),
            })
        })
        .collect::<Vec<_>>();
    json!({"boards": rows, "truncated": truncated})
}

async fn read_board(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    arguments: ReadBoardArguments,
) -> Result<Value, ApiError> {
    let board = arguments.board;
    let (view, canvas, claimants) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_authority_state(&state, log)?;
        let view = state
            .reads_board(board, log.acting)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        let claimants = view
            .claimants
            .iter()
            .map(|bot| bot_ref(&state, log.acting, *bot))
            .collect::<Vec<_>>();
        let canvas = state
            .board_canvas(board)
            .map(|canvas| {
                canvas
                    .docs
                    .iter()
                    .map(|doc| {
                        json!({
                            "doc": doc.doc,
                            "revision": doc.revision,
                            "updated_at": doc.updated_at,
                            "updated_by": doc.updated_by,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        (view, canvas, claimants)
    };
    // The Task list is the Board's own read path, so a Grant change between
    // the two reads refuses the Tasks instead of exposing them.
    let tasks =
        crate::commands::list_from_bot(&plane.store, &plane.state, board, log.acting).await?;
    let tasks = serde_json::from_value::<Vec<TaskView>>(tasks)
        .map_err(|_| ApiError::internal("the Task read returned no Tasks"))?;
    let tasks_total = tasks.len();
    let selected = select_board_tasks(&tasks);
    let tasks_truncated = selected.len() < tasks_total;
    let account = plane.acting_account(log.acting)?;
    let context = plane.context(action);
    let outputs = crate::commands::board_outputs(&context, &account, board)
        .await?
        .result;
    let outputs = serde_json::from_value::<BoardOutputsResult>(outputs)
        .map_err(|_| ApiError::internal("the Outputs read returned no Outputs"))?;
    let pages = outputs
        .pages
        .iter()
        .take(MAX_BOARD_OUTPUTS)
        .map(|page| {
            json!({
                "page": page.id,
                "title": page.title,
                "access": page.access,
                "bot": page.bot,
                "updated": page.updated,
            })
        })
        .collect::<Vec<_>>();
    let files = outputs
        .files
        .iter()
        .rev()
        .take(MAX_BOARD_OUTPUTS)
        .map(|file| {
            json!({
                "file": file.id,
                "name": file.name,
                "media_type": file.media_type,
                "size": file.size,
                "author": file.author,
                "at": file.at,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "board": {
            "board": view.board,
            "name": view.name,
            "owner": view.owner,
            "archived": view.archived,
            "created": view.created,
            "tags": view.tags,
            "claimants": claimants,
        },
        "canvas": canvas,
        "tasks": selected,
        "tasks_total": tasks_total,
        "tasks_truncated": tasks_truncated,
        "outputs": {"pages": pages, "files": files},
    }))
}

/// Returns the Tasks one Board read shows: the open work plus recent results.
fn select_board_tasks(tasks: &[TaskView]) -> Vec<Value> {
    let mut ordered = tasks.to_vec();
    ordered.sort_by_key(|task| (task.created, task.task));
    let (mut selected, mut closed): (Vec<TaskView>, Vec<TaskView>) = ordered
        .into_iter()
        .partition(|task| !is_terminal(task.state));
    closed.sort_by_key(|task| std::cmp::Reverse((task.changed_seq, task.task)));
    for task in closed {
        if selected.len() >= MAX_BOARD_TASKS {
            break;
        }
        selected.push(task);
    }
    selected.truncate(MAX_BOARD_TASKS);
    selected
        .into_iter()
        .map(|task| {
            json!({
                "task": task.task,
                "thread": task.thread,
                "root_message": task.root_message,
                "state": task.state,
                "owner": task.owner,
                "assignee": task.assignee,
                "claimed_by": task.claimed_by,
                "tags": task.tags,
                "needs": task.needs,
            })
        })
        .collect()
}

fn is_terminal(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Completed | TaskState::Failed | TaskState::Canceled
    )
}

/// Returns a Bot identifier with its name when the acting User may use it.
fn bot_ref(state: &State, acting: Id, bot: Id) -> Value {
    let name = state.can_use_bot(bot, acting).map(|view| view.name.clone());
    json!({"id": bot, "name": name})
}

fn list_bots(state: &State, plane: &CommandPlane, acting: Id) -> Vec<Value> {
    let primary = state.primary_bot(acting);
    let mut bots = state
        .bots
        .values()
        .filter(|bot| bot.owner == acting)
        .collect::<Vec<_>>();
    bots.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    bots.into_iter()
        .map(|bot| {
            let computer = state.computers.get(&bot.computer);
            let online = computer.is_some_and(|computer| {
                viewed_computer(
                    computer,
                    &plane.runtime,
                    &plane.links,
                    &plane.ssh,
                    plane.worker_runtime.as_deref(),
                    plane.compute_meter.as_ref(),
                )
                .online
            });
            let status = state
                .runs
                .values()
                .filter(|run| run.bot == bot.id)
                .filter(|run| run.status.is_active())
                .max_by_key(|run| run.seq)
                .map_or("idle", |run| match run.status {
                    RunStatus::Waiting => "waiting",
                    _ => "working",
                });
            let skills = state
                .skills_of(bot.id)
                .into_iter()
                .map(|skill| json!({"id": skill.id, "name": skill.name}))
                .collect::<Vec<_>>();
            let mcps = state
                .mcps_of(bot.id, acting)
                .into_iter()
                .map(|server| json!({"id": server.server, "name": server.name}))
                .collect::<Vec<_>>();
            json!({
                "id": bot.id,
                "name": bot.name,
                "owner": bot.owner,
                "is_primary": primary == Some(bot.id),
                "manage_bots": bot.manage_bots,
                "computer": bot.computer,
                "computer_online": online,
                "model": bot.model.or_else(|| state.default_model().map(|model| model.id)),
                "thinking": bot.thinking,
                "access": bot.access,
                "instructions": bot.instructions,
                "skills": skills,
                "mcp_servers": mcps,
                "status": status,
            })
        })
        .collect()
}

fn list_computers(state: &State, plane: &CommandPlane, acting: Id) -> Vec<Value> {
    let mut computers = state
        .computers
        .values()
        .filter(|computer| computer.owner == acting)
        .collect::<Vec<_>>();
    computers.sort_by_key(|computer| computer.id);
    computers
        .into_iter()
        .map(|computer| {
            serde_json::to_value(viewed_computer(
                computer,
                &plane.runtime,
                &plane.links,
                &plane.ssh,
                plane.worker_runtime.as_deref(),
                plane.compute_meter.as_ref(),
            ))
            .unwrap_or(Value::Null)
        })
        .collect()
}

fn list_capabilities(state: &State, log: &RunLog<'_>) -> Value {
    let mut models = state.models.values().collect::<Vec<_>>();
    models.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    let models = models
        .into_iter()
        .map(|model| {
            json!({
                "id": model.id,
                "name": model.name,
                "context_limit": model.context_limit,
                "max_output": model.max_output,
                "reads_images": model.reads_images,
                "thinks": model.thinks,
                "tools": model.tools,
                "is_default": model.is_default,
            })
        })
        .collect::<Vec<_>>();
    let skills = state
        .skills
        .iter()
        .filter(|skill| {
            skill.library == SkillLibrary::Space
                || skill.bot.is_some_and(|bot| {
                    state
                        .bots
                        .get(&bot)
                        .is_some_and(|owner| owner.owner == log.acting)
                })
        })
        .filter(|skill| state.plugin_offers(skill.plugin))
        .map(|skill| json!({"id": skill.id, "name": skill.name, "description": skill.description}))
        .collect::<Vec<_>>();
    let mcps = state
        .mcps
        .iter()
        .filter(|server| {
            server.scope == McpScope::Space
                || (server.scope == McpScope::User && server.user == Some(log.acting))
        })
        .filter(|server| state.plugin_offers(server.plugin))
        .map(|server| json!({"id": server.server, "name": server.name, "scope": server.scope}))
        .collect::<Vec<_>>();
    json!({"models": models, "skills": skills, "mcp_servers": mcps})
}

/// Returns a member's stable display name for an Approval summary.
fn member_name(state: &State, acting: Id, member: GroupMemberRef) -> String {
    match member {
        GroupMemberRef::User { id } => state
            .users
            .get(&id)
            .map_or_else(|| id.to_string(), |user| user.display_name.clone()),
        // A Bot the acting User cannot use keeps its identifier: the card must
        // not name an object that User cannot read.
        GroupMemberRef::Bot { id } => state
            .bots
            .get(&id)
            .filter(|bot| bot.access.allows(bot.owner, acting))
            .map_or_else(|| id.to_string(), |bot| bot.name.clone()),
    }
}

/// Returns a principal's stable display name for an Approval summary.
fn principal_name(state: &State, acting: Id, principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => member_name(state, acting, GroupMemberRef::User { id }),
        GroupPrincipal::Bot { id } => member_name(state, acting, GroupMemberRef::Bot { id }),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

/// Reads names for a management Approval without exposing private content.
///
/// A Bot or Group the acting User does not own or manage contributes no name:
/// the Approval must not tell a reader about an object it cannot see.
pub(crate) fn summary_names(
    state: &State,
    acting: Id,
    tool: &str,
    arguments: &Value,
) -> (Option<String>, Option<String>) {
    let id = |field: &str| {
        arguments
            .get(field)
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Id>().ok())
    };
    match tool {
        neha_loop::tools::SPACE_UPDATE_BOT | neha_loop::tools::SPACE_DELETE_BOT => {
            let bot = id("bot")
                .and_then(|bot| state.bots.get(&bot))
                .filter(|bot| bot.owner == acting);
            (bot.map(|bot| bot.name.clone()), None)
        }
        neha_loop::tools::SPACE_ADD_GROUP_MEMBER | neha_loop::tools::SPACE_REMOVE_GROUP_MEMBER => {
            let group = id("group")
                .and_then(|group| state.groups.get(&group))
                .filter(|group| manages_group(state, group.id, acting));
            let Some(group) = group else {
                return (None, None);
            };
            let member = arguments
                .get("member")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok());
            let name = group.name.clone();
            (
                Some(name),
                member.map(|member| member_name(state, acting, member)),
            )
        }
        neha_loop::tools::SPACE_SET_GROUP_GRANT | neha_loop::tools::SPACE_REVOKE_GROUP_GRANT => {
            let group = id("group")
                .and_then(|group| state.groups.get(&group))
                .filter(|group| manages_group(state, group.id, acting));
            let Some(group) = group else {
                return (None, None);
            };
            let principal = arguments
                .get("principal")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok());
            let name = group.name.clone();
            (
                Some(name),
                principal.map(|principal| principal_name(state, acting, principal)),
            )
        }
        neha_loop::tools::SPACE_SUBSCRIBE_GROUP_BOT => {
            let group = id("group")
                .and_then(|group| state.groups.get(&group))
                .filter(|group| manages_group(state, group.id, acting));
            let Some(group) = group else {
                return (None, None);
            };
            let bot = id("bot")
                .and_then(|bot| state.bots.get(&bot))
                .filter(|bot| bot.access.allows(bot.owner, acting));
            let name = group.name.clone();
            (Some(name), bot.map(|bot| bot.name.clone()))
        }
        neha_loop::tools::SPACE_UPDATE_BOARD
        | neha_loop::tools::SPACE_DELETE_BOARD
        | neha_loop::tools::SPACE_ROUTE_TO_BOARD => {
            let board = id("board")
                .and_then(|board| state.boards.get(&board))
                .filter(|board| state.reads_board(board.board, acting).is_some());
            let Some(board) = board else {
                return (None, None);
            };
            // One Grant change names its principal on the card; several do not.
            let principal = arguments
                .get("grants")
                .and_then(Value::as_array)
                .filter(|grants| grants.len() == 1)
                .and_then(|grants| grants[0].get("principal").cloned())
                .or_else(|| {
                    arguments
                        .get("revoke_grants")
                        .and_then(Value::as_array)
                        .filter(|principals| principals.len() == 1)
                        .and_then(|principals| principals.first().cloned())
                })
                .and_then(|value| serde_json::from_value::<GroupPrincipal>(value).ok());
            (
                Some(board.name.clone()),
                principal.map(|principal| principal_name(state, acting, principal)),
            )
        }
        _ => (None, None),
    }
}

/// Returns whether the acting User manages a Group.
fn manages_group(state: &State, group: Id, acting: Id) -> bool {
    state
        .group_role(group, acting)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
}
