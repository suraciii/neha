//! Routes the Boards and their Tasks to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one board command.
pub(super) async fn dispatch(
    context: &BoardEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::TaskCreate {
            group,
            title,
            text,
            state,
            start_run,
            assignee,
            tags,
            needs,
            file_ids,
            source_chat,
        } => {
            board::task_create(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                group,
                text,
                assignee,
                tags,
                needs,
                TaskCreateOptions {
                    title,
                    state,
                    start_run: start_run.unwrap_or(false),
                    file_ids: file_ids.unwrap_or_default(),
                    source_chat,
                },
            )
            .await
        }
        CommandCall::TaskPromote {
            message,
            board,
            title,
            state,
            assignee,
            tags,
            needs,
        } => {
            board::task_promote(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                message,
                board,
                title,
                state,
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskUpdate {
            task,
            title,
            clear_title,
            clear_assignee,
            assignee,
            tags,
            needs,
        } => {
            board::task_update(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                task,
                title,
                clear_title.unwrap_or(false),
                clear_assignee.unwrap_or(false),
                assignee,
                tags,
                needs,
            )
            .await
        }
        CommandCall::TaskSetState {
            task,
            state,
            title,
            reason,
        } => {
            board::task_set_state(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                task,
                state,
                title,
                reason,
            )
            .await
        }
        CommandCall::TaskList {
            group,
            board,
            after_task,
            limit,
            archived,
        } => board::task_list(context, account, group, board, after_task, limit, archived).await,
        CommandCall::TaskShow { task } => board::task_show(context, account, task).await,
        CommandCall::TaskCancel { task } => {
            board::task_cancel(context, account, command_id, fingerprint, task).await
        }
        CommandCall::TaskReopen { task } => {
            board::task_reopen(context, account, command_id, fingerprint, task).await
        }
        CommandCall::TaskComplete { task, summary } => {
            board::task_complete(context, account, command_id, fingerprint, task, summary).await
        }
        CommandCall::TaskArchive { task, archived } => {
            board::task_archive(context, account, command_id, fingerprint, task, archived).await
        }
        CommandCall::TaskArchiveCompleted { chat } => {
            board::task_archive_completed(context, account, command_id, fingerprint, chat).await
        }
        CommandCall::ThreadArchive {
            chat,
            thread,
            archived,
        } => {
            board::thread_archive(
                context,
                account,
                command_id,
                fingerprint,
                chat,
                thread,
                archived,
            )
            .await
        }
        CommandCall::BoardCreate {
            name,
            description,
            users,
            bots,
            claimants,
            tags,
            public,
        } => {
            board::board_create(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                BoardCreateInput {
                    name,
                    description,
                    users,
                    bots,
                    claimants,
                    tags,
                    public,
                },
            )
            .await
        }
        CommandCall::BoardGrantSet {
            board,
            principal,
            role,
        } => {
            board::board_grant(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                principal,
                Some(role),
            )
            .await
        }
        CommandCall::BoardGrantRevoke { board, principal } => {
            board::board_grant(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                principal,
                None,
            )
            .await
        }
        CommandCall::BoardArchive { board, archived } => {
            board::board_archive(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                archived,
            )
            .await
        }
        CommandCall::BoardCanvasSave {
            board,
            expected_revision,
            content,
        } => {
            board::board_canvas_save(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                expected_revision,
                content,
            )
            .await
        }
        CommandCall::BoardLibrary {
            board,
            pages_cursor,
            files_cursor,
            limit,
        } => {
            page::board_library(
                context.core,
                account,
                board,
                pages_cursor,
                files_cursor,
                limit,
            )
            .await
        }
        CommandCall::BoardFileDelete { board, file } => {
            board::board_file_delete(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                file,
            )
            .await
        }
        CommandCall::BoardUpdate {
            board,
            name,
            claimants,
            tags,
            description,
            clear_description,
        } => {
            board::board_update(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                board,
                name,
                claimants,
                tags,
                description,
                clear_description,
            )
            .await
        }
        CommandCall::BoardDelete { board } => {
            board::board_delete(context, account, command_id, fingerprint, board).await
        }
        CommandCall::BoardList { archived } => board::board_list(context, account, archived).await,
        CommandCall::BoardShow { board } => board::board_show(context, account, board).await,
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
