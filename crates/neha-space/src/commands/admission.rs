//! What every command must settle before its handler runs.
//!
//! The first layer admits a write wherever it enters the Space: the caller is
//! still a Member, the Space is not write-frozen, the command's fingerprint is
//! stable, and the Record decides the role because a role change writes the
//! Record and Membership row separately. The second layer classifies the
//! WebSocket command surface with [`spec`], so a write's admission and its
//! protocol capability live in one exhaustive table.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::surface::{
    CommandCall, NOTIFICATION_MUTE_CAPABILITY, PRESENCE_CAPABILITY, STANDING_WORK_CAPABILITY,
};
use sha2::{Digest, Sha256};

use crate::error::ApiError;
use crate::identity::Account;
use crate::secrets::Secrets;

use super::CommandContext;

/// Admits the first layer of one write.
///
/// `write` is false only for a call the caller classified as a read.
/// `check_member` stays false where the caller already owns the Membership
/// check (the Bot HTTP bearer, an in-loop `action_started`) or where it cannot
/// apply (the departure cleanup's subject has already left). The error texts
/// are the ones the command surface has always answered with.
pub(crate) async fn admit_write_gate(
    context: &CommandContext<'_>,
    acting: Id,
    write: bool,
    check_member: bool,
) -> Result<(), ApiError> {
    let member_active = if check_member {
        context.delegated_member_active(acting).await?
    } else {
        true
    };
    neha_bot::run::admission::write_gate(member_active, write, context.secrets)
        .map_err(ApiError::from)
}

/// Admits one command and returns the caller's recorded role with its
/// fingerprint.
pub(super) async fn admit(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    command: &CommandCall,
) -> Result<(Account, String), ApiError> {
    admit_write_gate(
        context,
        account.id,
        spec(command).access == Access::Write,
        true,
    )
    .await?;
    // A Vault command carries a value the Record never keeps. Its fingerprint
    // is keyed with the Space's master key, and the caller and command id are
    // part of what is keyed: a stolen command table cannot confirm a guessed
    // short value offline, and another Account reusing a recorded command id
    // can neither match nor learn from the mismatch.
    let fingerprint = match command {
        CommandCall::VaultSet(_)
        | CommandCall::VaultSubmit { .. }
        | CommandCall::VaultSubmitScoped(_)
        | CommandCall::VaultReplace { .. } => {
            bound_fingerprint(context.secrets, "vault", command_id, account.id, command)?
        }
        // An SSH create or update carries a key or password the Record never
        // keeps. Its fingerprint is keyed for the same reason a Vault value's
        // is: the command table must not confirm a guessed secret offline.
        CommandCall::ComputerSshCreate(_) | CommandCall::ComputerSshUpdate(_) => {
            bound_fingerprint(context.secrets, "ssh", command_id, account.id, command)?
        }
        _ => fingerprint(command)?,
    };
    // The record decides a role; the account row is what authenticates the
    // call. A change that reached the record but not the row must not make a
    // demoted Admin keep acting or refuse the new Owner.
    let account = account_with_recorded_role(context.state, account)?;

    Ok((account, fingerprint))
}

/// Whether a command only reads the Space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// The command appends no event and changes no shared state.
    Read,
    /// The command may append events or change process-local state.
    Write,
}

/// What the command surface decides about one `CommandCall`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spec {
    /// Whether the command is a write.
    pub(crate) access: Access,
    /// The protocol capability a connection needs to send it.
    pub(crate) capability: Option<&'static str>,
}

impl Spec {
    const fn read() -> Self {
        Self {
            access: Access::Read,
            capability: None,
        }
    }

    const fn write() -> Self {
        Self {
            access: Access::Write,
            capability: None,
        }
    }

    const fn read_with(capability: &'static str) -> Self {
        Self {
            access: Access::Read,
            capability: Some(capability),
        }
    }

    const fn write_with(capability: &'static str) -> Self {
        Self {
            access: Access::Write,
            capability: Some(capability),
        }
    }
}

/// Classifies every `CommandCall` variant with one arm each.
///
/// The match below has no wildcard, so adding a variant fails to compile until
/// it is classified. The generated counts make a stale classification visible
/// to the test that pins them: one arm per variant means the two groups add up
/// to the enum's variant count.
macro_rules! command_specs {
    (
        read { $($read:pat => $read_spec:expr),+ $(,)? }
        write { $($write:pat => $write_spec:expr),+ $(,)? }
    ) => {
        // The counts exist for the test that pins them; a build without tests
        // has no reader.
        #[cfg(test)]
        /// The number of variants classified as reads.
        pub(crate) const SPEC_READ_ARMS: usize = [$(stringify!($read)),+].len();
        #[cfg(test)]
        /// The number of variants classified as writes.
        pub(crate) const SPEC_WRITE_ARMS: usize = [$(stringify!($write)),+].len();
        #[cfg(test)]
        /// The number of classified variants.
        pub(crate) const SPEC_ARMS: usize = SPEC_READ_ARMS + SPEC_WRITE_ARMS;

        /// Returns whether one command writes and what capability it needs.
        pub(crate) fn spec(command: &CommandCall) -> Spec {
            match command {
                $($read => $read_spec,)+
                $($write => $write_spec,)+
            }
        }
    };
}

command_specs! {
    read {
        CommandCall::NotificationList => Spec::read_with(NOTIFICATION_MUTE_CAPABILITY),
        CommandCall::PreferenceList => Spec::read(),
        CommandCall::StandingWorkList { .. } => Spec::read_with(STANDING_WORK_CAPABILITY),
        CommandCall::StandingWorkHistory { .. } => Spec::read_with(STANDING_WORK_CAPABILITY),
        CommandCall::SubagentList { .. } => Spec::read(),
        CommandCall::SubagentShow { .. } => Spec::read(),
        CommandCall::CatalogList => Spec::read(),
        CommandCall::CatalogShow { .. } => Spec::read(),
        CommandCall::CatalogSearch(_) => Spec::read(),
        CommandCall::CatalogStatus => Spec::read(),
        CommandCall::ProviderList => Spec::read(),
        CommandCall::ModelList => Spec::read(),
        CommandCall::ProviderPreview(_) => Spec::read(),
        CommandCall::ProviderTest(_) => Spec::read(),
        CommandCall::ComputerList => Spec::read(),
        CommandCall::ComputerMcpConfigGet { .. } => Spec::read(),
        CommandCall::ProcessSessionList(_) => Spec::read(),
        CommandCall::ProcessSessionInspect(_) => Spec::read(),
        CommandCall::ProcessSessionStop(_) => Spec::write(),
        CommandCall::ComputerCapabilities => Spec::read(),
        CommandCall::ComputerAdminInventory => Spec::read(),
        CommandCall::ComputerSshProbe(_) => Spec::read(),
        CommandCall::BotList => Spec::read(),
        CommandCall::BotShow { .. } => Spec::read(),
        CommandCall::ChatList => Spec::read(),
        CommandCall::ConversationList => Spec::read(),
        CommandCall::GroupList => Spec::read(),
        CommandCall::GroupShow { .. } => Spec::read(),
        CommandCall::GroupThreadsList { .. } => Spec::read(),
        CommandCall::TaskList { .. } => Spec::read(),
        CommandCall::TaskShow { .. } => Spec::read(),
        CommandCall::BoardList { .. } => Spec::read(),
        CommandCall::BoardLibrary { .. } => Spec::read(),
        CommandCall::BoardShow { .. } => Spec::read(),
        CommandCall::FileList { .. } => Spec::read(),
        CommandCall::PageShow { .. } => Spec::read(),
        CommandCall::PageLibrary { .. } => Spec::read(),
        CommandCall::ChatRead { .. } => Spec::read(),
        CommandCall::ConversationRead { .. } => Spec::read(),
        CommandCall::Search(_) => Spec::read(),
        CommandCall::RunShow { .. } => Spec::read(),
        CommandCall::RunList(_) => Spec::read(),
        CommandCall::RunTrace(_) => Spec::read(),
        CommandCall::RunItemDetail(_) => Spec::read(),
        CommandCall::AttentionList => Spec::read(),
        // Reading suggestions for an empty Chat records no event; any Model
        // call it makes goes through the existing metered assist path.
        CommandCall::ChatSuggestions { .. } => Spec::read(),
        // The digest reads the projection and may call the shared read-only
        // assist helper, which can bill a Model usage row. It appends no event
        // and changes no shared state, so it stays a read.
        CommandCall::DigestSnapshot { .. } => Spec::read(),
        CommandCall::ApprovalList { .. } => Spec::read(),
        CommandCall::QuestionList { .. } => Spec::read(),
        CommandCall::RuleList { .. } => Spec::read(),
        CommandCall::McpList => Spec::read(),
        CommandCall::McpTools { .. } => Spec::read(),
        // A resource read writes nothing here or on the server: it relays one
        // `ui://` document. A tool call stays a write, because a server's tool
        // may change data.
        CommandCall::McpAppResource(_) => Spec::read(),
        CommandCall::McpSignInStatus { .. } => Spec::read(),
        // The info handler reads the projection and the server's public
        // authorization metadata; it records nothing.
        CommandCall::McpOAuthInfo { .. } => Spec::read(),
        CommandCall::SkillList { .. } => Spec::read(),
        // Showing a skill reads its stored document; it records no event.
        CommandCall::SkillDetail { .. } => Spec::read(),
        CommandCall::PluginDetail { .. } => Spec::read(),
        CommandCall::PluginPreview { .. } => Spec::read(),
        CommandCall::PluginBrowse { .. } => Spec::read(),
        CommandCall::PluginPreviewIndex { .. } => Spec::read(),
        CommandCall::PluginPreviewUrl(_) => Spec::read(),
        CommandCall::PublicDirectorySearch { .. } => Spec::read(),
        CommandCall::PluginList => Spec::read(),
        CommandCall::MemoryList { .. } => Spec::read(),
        CommandCall::VaultList { .. } => Spec::read(),
        CommandCall::SpaceSettings => Spec::read(),
        // Reading the Space summary records nothing and needs no capability.
        CommandCall::SpaceInfo => Spec::read(),
        // Reading resolved feature flags records nothing; gated by server hello capability.
        CommandCall::FeatureFlags => Spec::read(),
        CommandCall::UserList => Spec::read(),
        CommandCall::UsageSummary(_) => Spec::read(),
        CommandCall::QuotaStatus => Spec::read(),
        CommandCall::SpaceQuotaGet => Spec::read(),
    }
    write {
        CommandCall::NotificationMute { .. } => Spec::write_with(NOTIFICATION_MUTE_CAPABILITY),
        CommandCall::PreferenceSet { .. } => Spec::write(),
        CommandCall::PreferenceApprovalModeSet { .. } => Spec::write(),
        CommandCall::ApprovalExceptionAdd { .. } => Spec::write(),
        CommandCall::ApprovalExceptionRemove { .. } => Spec::write(),
        CommandCall::ApprovalExceptionToggle { .. } => Spec::write(),
        CommandCall::LabsSet(_) => Spec::write(),
        CommandCall::SpaceReviewModelSet { .. } => Spec::write(),
        CommandCall::UserPrimaryBotSet { .. } => Spec::write(),
        CommandCall::PresenceReport { .. } => Spec::write_with(PRESENCE_CAPABILITY),
        // The digest watermark is process-local state, so it is a write even
        // though it appends no event; repeating it with no newer outcome only
        // advances the reported time.
        CommandCall::DigestAck { .. } => Spec::write(),
        CommandCall::StandingWorkCreate(_) => Spec::write_with(STANDING_WORK_CAPABILITY),
        CommandCall::StandingWorkUpdate(_) => Spec::write_with(STANDING_WORK_CAPABILITY),
        CommandCall::StandingWorkRemove { .. } => Spec::write_with(STANDING_WORK_CAPABILITY),
        CommandCall::StandingWorkRun { .. } => Spec::write_with(STANDING_WORK_CAPABILITY),
        CommandCall::ProviderAdd(_) => Spec::write(),
        CommandCall::ProviderConnect(_) => Spec::write(),
        CommandCall::ProviderRefresh { .. } => Spec::write(),
        CommandCall::ProviderUpdate(_) => Spec::write(),
        CommandCall::ProviderEdit(_) => Spec::write(),
        CommandCall::ProviderRemove { .. } => Spec::write(),
        CommandCall::CatalogRefresh => Spec::write(),
        CommandCall::ModelDefault { .. } => Spec::write(),
        CommandCall::ModelThinkingSet { .. } => Spec::write(),
        CommandCall::ModelSet(_) => Spec::write(),
        CommandCall::ModelSetEnabled(_) => Spec::write(),
        CommandCall::ModelReset { .. } => Spec::write(),
        CommandCall::SpaceQuotaDefaultSet(_) => Spec::write(),
        CommandCall::SpaceQuotaMemberSet(_) => Spec::write(),
        CommandCall::ComputerAdd { .. } => Spec::write(),
        CommandCall::ComputerCreate(_) => Spec::write(),
        CommandCall::ComputerUpdate(_) => Spec::write(),
        CommandCall::ComputerExecutionPolicySet { .. } => Spec::write(),
        CommandCall::ComputerPermissionRequest { .. } => Spec::write(),
        CommandCall::ComputerMcpConfigSet { .. } => Spec::write(),
        CommandCall::ComputerRename { .. } => Spec::write(),
        CommandCall::ComputerReset { .. } => Spec::write(),
        CommandCall::ComputerRevoke { .. } => Spec::write(),
        CommandCall::ComputerGrantAdd { .. } => Spec::write(),
        CommandCall::ComputerGrantRemove { .. } => Spec::write(),
        CommandCall::ComputerWake { .. } => Spec::write(),
        CommandCall::ComputerStop { .. } => Spec::write(),
        CommandCall::ComputerAdminStop { .. } => Spec::write(),
        CommandCall::ComputerDelete { .. } => Spec::write(),
        CommandCall::ComputerSshCreate(_) => Spec::write(),
        CommandCall::ComputerSshUpdate(_) => Spec::write(),
        CommandCall::BotCreate(_) => Spec::write(),
        CommandCall::BotUpdate(_) => Spec::write(),
        CommandCall::BotSharing(_) => Spec::write(),
        CommandCall::BotDelete { .. } => Spec::write(),
        CommandCall::BotMove { .. } => Spec::write(),
        CommandCall::GroupCreate(_) => Spec::write(),
        CommandCall::GroupUpdate(_) => Spec::write(),
        CommandCall::GroupGrantSet { .. } => Spec::write(),
        CommandCall::GroupGrantRevoke { .. } => Spec::write(),
        CommandCall::GroupBotSubscribe { .. } => Spec::write(),
        CommandCall::GroupMemberAdd { .. } => Spec::write(),
        CommandCall::GroupMemberRemove { .. } => Spec::write(),
        CommandCall::GroupLeave { .. } => Spec::write(),
        CommandCall::GroupDelete { .. } => Spec::write(),
        CommandCall::TaskCreate { .. } => Spec::write(),
        CommandCall::TaskPromote { .. } => Spec::write(),
        CommandCall::TaskUpdate { .. } => Spec::write(),
        CommandCall::TaskCancel { .. } => Spec::write(),
        CommandCall::TaskReopen { .. } => Spec::write(),
        CommandCall::BoardCreate { .. } => Spec::write(),
        CommandCall::BoardGrantSet { .. } => Spec::write(),
        CommandCall::BoardGrantRevoke { .. } => Spec::write(),
        CommandCall::BoardArchive { .. } => Spec::write(),
        CommandCall::BoardCanvasSave { .. } => Spec::write(),
        CommandCall::BoardFileDelete { .. } => Spec::write(),
        CommandCall::BoardUpdate { .. } => Spec::write(),
        CommandCall::BoardDelete { .. } => Spec::write(),
        CommandCall::GroupCanvasSave { .. } => Spec::write(),
        CommandCall::ChatOpen { .. } => Spec::write(),
        CommandCall::PageSharing { .. } => Spec::write(),
        CommandCall::PageRename { .. } => Spec::write(),
        CommandCall::PageDelete { .. } => Spec::write(),
        CommandCall::PagePublicLinkEnable { .. } => Spec::write(),
        CommandCall::PagePublicLinkRevoke { .. } => Spec::write(),
        // A pin is the caller's own row and appends no event, but it changes
        // shared state the next Library read shows.
        CommandCall::LibraryPinSet { .. } => Spec::write(),
        CommandCall::MessageSend(_) => Spec::write(),
        CommandCall::RunStop { .. } => Spec::write(),
        CommandCall::SubagentStop { .. } => Spec::write(),
        CommandCall::ApprovalDecide { .. } => Spec::write(),
        CommandCall::QuestionDecide { .. } => Spec::write(),
        CommandCall::TakeoverDecide { .. } => Spec::write(),
        CommandCall::ControlRelease { .. } => Spec::write(),
        CommandCall::RuleAdd { .. } => Spec::write(),
        CommandCall::RuleRemove { .. } => Spec::write(),
        CommandCall::SkillAdd(_) => Spec::write(),
        CommandCall::SkillUpdate(_) => Spec::write(),
        CommandCall::SkillRemove { .. } => Spec::write(),
        CommandCall::BotSkillEnable { .. } => Spec::write(),
        CommandCall::BotSkillDisable { .. } => Spec::write(),
        CommandCall::McpAdd(_) => Spec::write(),
        CommandCall::McpAppCall(_) => Spec::write(),
        CommandCall::McpRemove { .. } => Spec::write(),
        CommandCall::McpConnect { .. } => Spec::write(),
        CommandCall::McpSignInStart(_) => Spec::write(),
        CommandCall::McpSignInFinish { .. } => Spec::write(),
        CommandCall::McpOAuthClientSet { .. } => Spec::write(),
        CommandCall::McpOAuthClientClear { .. } => Spec::write(),
        CommandCall::BotMcpEnable { .. } => Spec::write(),
        CommandCall::BotMcpDisable { .. } => Spec::write(),
        CommandCall::PluginInstall { .. } => Spec::write(),
        CommandCall::PluginInstallPinned { .. } => Spec::write(),
        CommandCall::PluginInstallIndex { .. } => Spec::write(),
        CommandCall::PluginInstallUrl(_) => Spec::write(),
        CommandCall::PluginRemove { .. } => Spec::write(),
        CommandCall::PluginEnable { .. } => Spec::write(),
        CommandCall::PluginDisable { .. } => Spec::write(),
        CommandCall::MemorySave { .. } => Spec::write(),
        CommandCall::MemoryRemove { .. } => Spec::write(),
        CommandCall::VaultSet(_) => Spec::write(),
        CommandCall::VaultRemove { .. } => Spec::write(),
        CommandCall::VaultSubmit { .. } => Spec::write(),
        CommandCall::VaultSubmitScoped(_) => Spec::write(),
        CommandCall::VaultDecline { .. } => Spec::write(),
        CommandCall::VaultUpdate(_) => Spec::write(),
        CommandCall::VaultReplace { .. } => Spec::write(),
        CommandCall::SpaceUpdate { .. } => Spec::write(),
        CommandCall::SpaceQuotasUpdate { .. } => Spec::write(),
        CommandCall::UserSetRole { .. } => Spec::write(),
        CommandCall::UserTransfer { .. } => Spec::write(),
    }
}

/// Returns the account with the role the record gives it.
///
/// The account row authenticates who is calling; the record decides what the
/// caller may do. A role change writes both, but a crash between the two
/// leaves the row behind, and this closes that gap for every command.
fn account_with_recorded_role(
    state: neha_record::state::StateRef<'_>,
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
