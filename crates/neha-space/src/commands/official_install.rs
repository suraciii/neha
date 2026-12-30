//! Installing one built-in official package into a Space's library.
//!
//! Bot creation, Bot template import, and Space management tools all install
//! official packages through this shared entry point, so every caller reads
//! the package before its locks and publishes the same install plan under
//! them.

use neha::id::Id;
use neha::record::EventDraft;
use neha_record_sql::store::SecretWrite;

use super::PluginsEnv;
use super::authority::require_still_administers;
use super::plugins::{
    InstalledServer, InstalledSkill, PreparedInstall, plan_package_install, prepare_install,
    read_index_package,
};
use crate::error::ApiError;
use crate::identity::Account;

/// One built-in official package read and checked for a standard install.
///
/// Reading runs before the import takes its locks, exactly as an interactive
/// install reads before locking; the package comes from the enabled built-in
/// official directory and never from the network.
pub(super) struct OfficialInstall {
    /// The package, read and checked against this Neha version.
    prepared: PreparedInstall,
}

/// Reads and validates one built-in official package the import may install.
///
/// The package name must be one the built-in official directory offers and
/// the caller must still administer the Space. A package that already passed
/// these checks is installed under the import's locks by [`install_official`].
pub(super) async fn read_official_install(
    context: &PluginsEnv<'_>,
    account: &Account,
    name: &str,
) -> Result<OfficialInstall, ApiError> {
    require_still_administers(
        context.core.state,
        account,
        "only the Admin installs a package",
    )?;
    let read = read_index_package(context, crate::builtin_plugins::OFFICIAL, name, None).await?;
    require_still_administers(
        context.core.state,
        account,
        "only the Admin installs a package",
    )?;
    let prepared = prepare_install(read, None)?;
    Ok(OfficialInstall { prepared })
}

/// What one standard official install contributes to its caller's append.
pub(super) struct InstalledOfficial {
    /// The MCP servers the install created or kept.
    pub(super) servers: Vec<Id>,
    /// The skills the install created or kept in the Space's library.
    pub(super) skills: Vec<Id>,
    /// The servers' names and sign-in facts, in creation order.
    pub(super) server_views: Vec<InstalledServer>,
    /// The skills' names and script facts, in creation order.
    pub(super) skill_views: Vec<InstalledSkill>,
    /// Components the install left out, one reported line each.
    pub(super) skipped: Vec<String>,
    /// The install's event drafts, in record order: rule removals, the
    /// package event, component events, and any skipped report.
    pub(super) drafts: Vec<EventDraft>,
    /// The credentials that leave atomically with removed servers.
    pub(super) secret_writes: Vec<SecretWrite>,
}

/// Plans and publishes one read official package under the caller's locks.
///
/// The caller holds `roles`, `library`, and `approvals` (and may hold
/// `computer_assignments` after them) and appends the returned drafts in its
/// own atomic command: nothing here appends, records a receipt, or invalidates
/// the MCP tool cache. A caller that became a non-Admin while waiting is
/// refused before any byte is written.
pub(super) async fn install_official(
    context: &PluginsEnv<'_>,
    account: &Account,
    install: &OfficialInstall,
) -> Result<InstalledOfficial, ApiError> {
    require_still_administers(
        context.core.state,
        account,
        "only the Admin installs a package",
    )?;
    let planned = plan_package_install(context, account, &install.prepared, None).await?;
    Ok(InstalledOfficial {
        servers: planned.servers,
        skills: planned.skills,
        server_views: planned.server_views,
        skill_views: planned.skill_views,
        skipped: planned.skipped,
        drafts: planned.drafts,
        secret_writes: planned.secret_writes,
    })
}
