//! Routes the plugins and the public directory to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one plugins command.
pub(super) async fn dispatch(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::PluginInstallPinned { source, digest } => {
            plugin_install(context, account, command_id, fingerprint, source, digest).await
        }
        CommandCall::PluginDetail { plugin } => plugin_detail(context, account, plugin).await,
        CommandCall::PluginPreview { source } => plugin_preview(context, account, source).await,
        CommandCall::PluginBrowse { refresh } => plugin_browse(context, account, refresh).await,
        CommandCall::PluginPreviewIndex { index, name } => {
            plugin_preview_index(context, account, index, name).await
        }
        CommandCall::PluginInstallIndex {
            index,
            name,
            expected_digest,
            expected_source,
            expected_installed_digest,
        } => {
            plugin_install_index(
                context,
                account,
                command_id,
                fingerprint,
                index,
                name,
                expected_digest,
                expected_source,
                expected_installed_digest,
            )
            .await
        }
        CommandCall::PluginPreviewUrl(request) => {
            plugin_preview_url(context, account, request).await
        }
        CommandCall::PluginInstallUrl(request) => {
            plugin_install_url(context, account, command_id, fingerprint, request).await
        }
        CommandCall::PublicDirectorySearch { query } => {
            public_directory_search(context, account, query).await
        }
        CommandCall::PluginList => plugin_list(context, account).await,
        CommandCall::PluginRemove { plugin } => {
            plugin_remove(context, account, command_id, fingerprint, plugin).await
        }
        CommandCall::PluginEnable { plugin } => {
            plugin_set_enabled(context, account, command_id, fingerprint, plugin, true).await
        }
        CommandCall::PluginDisable { plugin } => {
            plugin_set_enabled(context, account, command_id, fingerprint, plugin, false).await
        }
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
