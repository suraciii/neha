//! The commands that pair, create, configure, and retire Computers.
//!
//! This family owns the Workspace and Desktop lifecycle, pairing and device
//! admission, and the quota that keeps a worker-backed Space within its
//! Desktop limits. The client-facing Computer views and the roster queries
//! Bot and Run commands share live in `commands::computer_views` and
//! `computer::roster`, so a Computer is never assembled under two different
//! rule sets.

use std::path::PathBuf;
use std::sync::Arc;

use neha::diagnostics::scrub_error;
use neha::error::ErrorCode;
use neha::record::{ComputerSharing, ScreenGeometry, SshAuthKind, SshComputerConfig};

use crate::computer_link::{Answer, ComputerLink};
use crate::error::identity_error;
use crate::identity::PairingRequest;
use crate::secrets::SshSecret;
use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};
use neha_ssh::SshProbeInput;

use super::*;

mod apps;
mod auto_update;
mod hosted;
mod lifecycle;
mod mcp;
mod pairing;
mod reset;
mod ssh;
#[cfg(test)]
mod tests;
mod update;
mod update_apply;

pub(crate) use self::apps::{computer_app_foreground_policy_set, computer_app_grant_revoke};
pub(crate) use self::auto_update::spawn as spawn_auto_update;
pub(crate) use self::hosted::{
    DesktopUsage, computer_create, desktop_usage, discard_hosted_workspace, fresh_hosted,
    hosted_workspace, offer_computer,
};
pub(crate) use self::lifecycle::{
    computer_admin_inventory, computer_admin_stop, computer_delete,
    computer_delete_for_member_leave, computer_grant_add, computer_grant_remove, computer_revoke,
    computer_stop, computer_wake,
};
pub(crate) use self::mcp::{computer_mcp_config_get, computer_mcp_config_set, computer_mcp_test};
pub(crate) use self::pairing::{
    computer_add, list_computers, local_computer, normalize_pairing_workspace,
};
pub(crate) use self::reset::computer_reset;
#[cfg(test)]
pub(crate) use self::reset::fail_archived_reset_settle_for_test;
pub(crate) use self::ssh::{
    computer_ssh_create, computer_ssh_create_after_probe, computer_ssh_probe, computer_ssh_update,
};
#[cfg(test)]
pub(crate) use self::ssh::{
    pause_ssh_probe_before_credential_for_test, pause_ssh_update_before_append_for_test,
};
#[cfg(test)]
pub(crate) use self::update::pause_geometry_precheck_for_test;
pub(crate) use self::update::{
    computer_execution_policy_set, computer_permission_request, computer_rename, computer_update,
};
pub(crate) use self::update_apply::{
    UpdateOutcome, apply_update, computer_apply_update, computer_set_update_policy, watch_update,
};

use self::hosted::derived_hosted_workspace;
use self::pairing::replay_owned_computer;
use crate::commands::computer_views::viewed_computer;
use crate::computer::roster::{bots_on, computer_users, fill_computer_roster};

/// Normalizes one SSH Computer's default remote directory.
///
/// An empty value means the login directory. A non-empty value is a POSIX
/// absolute path with no control characters, `..`, unsafe component, or
/// unbounded length; the normalized spelling is what the record keeps.
pub(crate) use neha_bot::run::ssh_plan::normalize_ssh_workspace;
