//! Routes the Chats, Conversations, Groups, Files, and search to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one chats command.
pub(super) async fn dispatch(
    context: &ChatsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::ChatList => chat_list(context, account).await,
        CommandCall::ConversationList => conversation_list(context, account).await,
        CommandCall::GroupCreate(arguments) => {
            group_create(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::GroupUpdate(arguments) => {
            group_update(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::GroupList => group_list(context, account).await,
        CommandCall::GroupShow { group } => group_show(context, account, group).await,
        CommandCall::GroupGrantSet {
            group,
            principal,
            role,
        } => {
            group_grant_set(
                context,
                account,
                command_id,
                fingerprint,
                group,
                principal,
                role,
            )
            .await
        }
        CommandCall::GroupGrantRevoke { group, principal } => {
            group_grant_revoke(context, account, command_id, fingerprint, group, principal).await
        }
        CommandCall::GroupBotSubscribe {
            group,
            bot,
            subscription,
        } => {
            group_bot_subscribe(
                context,
                account,
                command_id,
                fingerprint,
                group,
                bot,
                subscription,
            )
            .await
        }
        CommandCall::GroupThreadsList {
            group,
            archived,
            limit,
            before_seq,
            before_thread,
            threads,
        } => {
            group_threads_list(
                context,
                account,
                group,
                archived,
                limit,
                before_seq,
                before_thread,
                threads,
            )
            .await
        }
        CommandCall::GroupMemberAdd { group, member } => {
            group_member_add(context, account, command_id, fingerprint, group, member).await
        }
        CommandCall::GroupMemberRemove { group, member } => {
            group_member_remove(context, account, command_id, fingerprint, group, member).await
        }
        CommandCall::GroupLeave { group } => {
            group_leave(context, account, command_id, fingerprint, group).await
        }
        CommandCall::GroupDelete { group } => {
            group_delete(context, account, command_id, fingerprint, group).await
        }
        CommandCall::GroupArchive { group, archived } => {
            group_archive(context, account, command_id, fingerprint, group, archived).await
        }
        CommandCall::WorkPlanClear { chat, thread } => {
            chats::work_plan_clear(context, account, command_id, fingerprint, chat, thread).await
        }
        CommandCall::GroupCanvasSave {
            group,
            expected_revision,
            content,
        } => {
            chats::group_canvas_save(
                context,
                account,
                command_id,
                fingerprint,
                group,
                expected_revision,
                content,
            )
            .await
        }
        CommandCall::ChatOpen { bot } => {
            chat_open(context.core, account, command_id, fingerprint, bot).await
        }
        CommandCall::EntityResolve(arguments) => {
            crate::commands::entity_resolve::entity_resolve(context, account, arguments).await
        }
        CommandCall::FileList {
            chat,
            before_seq,
            limit,
        } => file_list(context, account, chat, before_seq, limit).await,
        CommandCall::ChatRead {
            chat,
            from,
            before_seq,
            limit,
            message,
        } => chat_read(context, account, chat, from, before_seq, limit, message).await,
        CommandCall::ConversationRead {
            conversation,
            from,
            thread,
            before_seq,
            limit,
            roots_only,
            message,
        } => {
            conversation_read(
                context,
                account,
                conversation,
                from,
                thread,
                before_seq,
                limit,
                roots_only,
                message,
            )
            .await
        }
        CommandCall::TaskStatusRefresh { tasks, threads } => {
            crate::commands::task_status::refresh(context.core, account, tasks, threads).await
        }
        CommandCall::Search(arguments) => search::search_command(context, account, arguments).await,
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
