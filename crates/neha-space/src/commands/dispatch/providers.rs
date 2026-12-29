//! Routes the Providers, the Model catalog, and Models to their handlers.
//!
//! The dispatcher owns no behavior: it matches the [`CommandCall`] variants
//! [`CommandCall::route`] sends here and hands each one to its handler with
//! the per-command values that handler reads. A variant from another domain
//! never reaches it, so a stray variant is an internal error rather than a
//! fall-through.

use super::super::*;

/// Dispatches one providers command.
pub(super) async fn dispatch(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    command: CommandCall,
) -> Result<Outcome, ApiError> {
    match command {
        CommandCall::ProviderAdd(arguments) => {
            provider_add(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderConnect(arguments) => {
            provider_connect(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderRefresh { provider } => {
            provider_refresh(context, account, command_id, fingerprint, provider).await
        }
        CommandCall::ProviderEdit(arguments) => {
            provider_edit(context, account, command_id, fingerprint, arguments).await
        }
        CommandCall::ProviderRemove { provider } => {
            provider_remove(context, account, command_id, fingerprint, provider).await
        }
        CommandCall::CatalogList => catalog_list(context).await,
        CommandCall::CatalogShow { vendor, protocol } => {
            catalog_show(context, vendor, protocol).await
        }
        CommandCall::CatalogSearch(search) => {
            catalog_search(context, search.query, search.protocol, search.limit).await
        }
        CommandCall::CatalogStatus => catalog_status(context).await,
        CommandCall::CatalogRefresh => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin refreshes the catalog"));
            }
            catalog_refresh(context, account, command_id, fingerprint).await
        }
        CommandCall::ProviderList => provider_list(context, account).await,
        CommandCall::ModelList => model_list(context, account).await,
        CommandCall::ModelDefault { model } => {
            if !account.is_admin {
                return Err(ApiError::forbidden("only the Admin sets the default Model"));
            }
            model_default(context, account, command_id, fingerprint, model).await
        }
        CommandCall::ModelSet(set) => {
            model_set(context, account, command_id, fingerprint, set).await
        }
        CommandCall::ModelSetEnabled(set) => {
            model_set_enabled(context, account, command_id, fingerprint, set).await
        }
        CommandCall::ModelReset { model, fields } => {
            model_reset(context, account, command_id, fingerprint, model, fields).await
        }
        CommandCall::ProviderPreview(preview) => {
            let allow_personal = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?
                .allow_personal_providers();
            if !account.is_admin && !allow_personal {
                return Err(ApiError::forbidden("only the Admin previews a Provider"));
            }
            provider_preview(context, preview).await
        }
        CommandCall::ProviderTest(test) => provider_test(context, account, test).await,
        _other => Err(ApiError::internal("command routed to the wrong domain")),
    }
}
