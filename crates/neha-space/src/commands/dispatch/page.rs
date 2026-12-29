//! Routes the Pages, the Library, and public links to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one page command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::PageShow { page } => page_show(context, account, page).await,
        CommandCall::PageLibrary { bot } => page_library(context, account, bot).await,
        CommandCall::PageRename { page, title } => {
            page_rename(context, account, command_id, fingerprint, page, title).await
        }
        CommandCall::PageSharing { page, access } => {
            page_sharing(context, account, command_id, fingerprint, page, access).await
        }
        CommandCall::PageDelete { page } => {
            page_delete(context, account, command_id, fingerprint, page).await
        }
        CommandCall::PagePublicLinkEnable { page } => {
            page_public_link_enable(context, account, command_id, fingerprint, page).await
        }
        CommandCall::PagePublicLinkRevoke { page } => {
            page_public_link_revoke(context, account, command_id, fingerprint, page).await
        }
        CommandCall::LibraryPinSet {
            scope,
            item_kind,
            item_id,
            pinned,
        } => {
            library_pin_set(
                CommandEnvelope {
                    context,
                    account,
                    command_id,
                    fingerprint,
                },
                scope,
                item_kind,
                item_id,
                pinned,
            )
            .await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
