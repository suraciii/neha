//! What every command must settle before its handler runs.
//!
//! Admitting a command decides three things in one place, in this order: the
//! caller is still a Member, the command's fingerprint comes from the caller
//! and command id when the payload is sensitive, and the Record decides the
//! role because a role change writes the Record and Membership row separately.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::surface::CommandCall;
use sha2::{Digest, Sha256};

use crate::identity::Account;
use crate::secrets::Secrets;
use crate::server::ApiError;

use super::CommandContext;

/// Admits one command and returns the caller's recorded role with its
/// fingerprint.
pub(super) async fn admit(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    command: &CommandCall,
) -> Result<(Account, String), ApiError> {
    if !context.delegated_member_active(account.id).await? {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    if !command_is_read_only(command) && context.secrets.legacy_import_pending() {
        return Err(ApiError::unavailable(
            "a legacy secret import is pending; repair or remove the unreadable file and restart",
        ));
    }
    // A Vault command carries a value the Record never keeps. Its fingerprint
    // is keyed with the Space's master key, and the caller and command id are
    // part of what is keyed: a stolen command table cannot confirm a guessed
    // short value offline, and another Account reusing a recorded command id
    // can neither match nor learn from the mismatch.
    let fingerprint = match command {
        CommandCall::VaultSet(_)
        | CommandCall::VaultSubmit { .. }
        | CommandCall::VaultReplace { .. } => {
            bound_fingerprint(context.secrets, "vault", command_id, account.id, command)?
        }
        _ => fingerprint(command)?,
    };
    // The record decides a role; the account row is what authenticates the
    // call. A change that reached the record but not the row must not make a
    // demoted Admin keep acting or refuse the new Owner.
    let account = account_with_recorded_role(context.state, account)?;

    Ok((account, fingerprint))
}

/// Returns whether a command only reads state. New commands fail closed until
/// they are classified here.
pub(crate) fn command_is_read_only(command: &CommandCall) -> bool {
    matches!(
        command,
        CommandCall::NotificationList
            | CommandCall::PreferenceList
            | CommandCall::StandingWorkList { .. }
            | CommandCall::StandingWorkHistory { .. }
            | CommandCall::SubagentList { .. }
            | CommandCall::SubagentShow { .. }
            | CommandCall::CatalogList
            | CommandCall::CatalogShow { .. }
            | CommandCall::CatalogStatus
            | CommandCall::ProviderList
            | CommandCall::ModelList
            | CommandCall::ProviderPreview(_)
            | CommandCall::ComputerList
            | CommandCall::ComputerCapabilities
            | CommandCall::ComputerAdminInventory
            | CommandCall::BotList
            | CommandCall::BotShow { .. }
            | CommandCall::ChatList
            | CommandCall::ConversationList
            | CommandCall::GroupList
            | CommandCall::GroupShow { .. }
            | CommandCall::GroupThreadsList { .. }
            | CommandCall::TaskList { .. }
            | CommandCall::TaskShow { .. }
            | CommandCall::BoardList
            | CommandCall::BoardShow { .. }
            | CommandCall::FileList { .. }
            | CommandCall::PageShow { .. }
            | CommandCall::PageLibrary { .. }
            | CommandCall::ChatRead { .. }
            | CommandCall::ConversationRead { .. }
            | CommandCall::Search(_)
            | CommandCall::RunShow { .. }
            | CommandCall::RunList(_)
            | CommandCall::RunTrace(_)
            | CommandCall::RunItemDetail(_)
            | CommandCall::ApprovalList { .. }
            | CommandCall::QuestionList { .. }
            | CommandCall::RuleList { .. }
            | CommandCall::McpList
            // A resource read writes nothing here or on the server: it relays
            // one `ui://` document. A tool call stays unclassified, because a
            // server's tool may change data.
            | CommandCall::McpAppResource(_)
            | CommandCall::McpSignInStatus { .. }
            | CommandCall::SkillList { .. }
            | CommandCall::PluginDetail { .. }
            | CommandCall::PluginPreview { .. }
            | CommandCall::PluginBrowse { .. }
            | CommandCall::PluginPreviewIndex { .. }
            | CommandCall::PluginList
            | CommandCall::MemoryList { .. }
            | CommandCall::VaultList { .. }
            | CommandCall::SpaceSettings
            | CommandCall::UserList
            | CommandCall::UsageSummary(_)
            | CommandCall::QuotaStatus
            | CommandCall::SpaceQuotaGet
    )
}

/// Returns the account with the role the record gives it.
///
/// The account row authenticates who is calling; the record decides what the
/// caller may do. A role change writes both, but a crash between the two
/// leaves the row behind, and this closes that gap for every command.
fn account_with_recorded_role(
    state: crate::state::StateRef<'_>,
    account: &Account,
) -> Result<Account, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let Some(user) = state.users.get(&account.id) else {
        return Err(ApiError::forbidden(
            "this account is not a User of the Space",
        ));
    };
    let mut account = account.clone();
    account.role = user.role;
    account.is_admin = user.role.administers();

    Ok(account)
}

/// Keys a sensitive command's fingerprint to its caller and command id.
///
/// The stored command table must never confirm a guessed password or Vault
/// value offline. The exact bytes are part of the replay contract: command
/// id, caller id, then the serialized command, separated by colons.
fn bound_fingerprint(
    secrets: &Secrets,
    domain: &str,
    command_id: Id,
    caller: Id,
    command: &CommandCall,
) -> Result<String, ApiError> {
    let mut payload = command_id.to_string().into_bytes();
    payload.push(b':');
    payload.extend_from_slice(caller.to_string().as_bytes());
    payload.push(b':');
    payload.extend_from_slice(
        &serde_json::to_vec(command).map_err(|_| ApiError::internal("bad command"))?,
    );
    Ok(secrets.command_fingerprint(domain, &payload))
}

pub(crate) fn fingerprint(command: &CommandCall) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(command).map_err(|_| ApiError::internal("bad command"))?;
    let digest = Sha256::digest(&bytes);

    Ok(format!("v1:{}", BASE64_URL_SAFE_NO_PAD.encode(digest)))
}
