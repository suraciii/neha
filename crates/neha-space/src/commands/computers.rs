//! The commands that pair, create, configure, and retire Computers.
//!
//! This family owns the Computer views clients read, the Workspace and
//! Desktop lifecycle, pairing and device admission, and the quota that
//! keeps a worker-backed Space within its Desktop limits. Bot creation and
//! movement call the same helpers so a Computer is never assembled under
//! two different rule sets.

use std::path::PathBuf;
use std::sync::Arc;

use neha::diagnostics::scrub_error;
use neha::error::ErrorCode;
use neha::record::{ComputerSharing, ScreenGeometry, SshAuthKind, SshComputerConfig};

use crate::computer_link::{AccessCapabilities, Answer, ComputerLink, SCREEN_GEOMETRY_TIMEOUT};
use crate::error::identity_error;
use crate::identity::PairingRequest;
use crate::secrets::SshSecret;
use crate::workers::WorkerPhase;
use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};
use neha_ssh::{SshPool, SshProbeInput, SshStatus};

use super::*;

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
mod view;

pub(crate) use self::auto_update::spawn as spawn_auto_update;
pub(crate) use self::hosted::{
    DesktopUsage, computer_create, desktop_usage, discard_hosted_workspace, fresh_hosted,
    hosted_computer_available, hosted_workspace, offer_computer,
};
pub(crate) use self::lifecycle::{
    computer_admin_inventory, computer_admin_stop, computer_delete,
    computer_delete_for_member_leave, computer_grant_add, computer_grant_remove, computer_revoke,
    computer_stop, computer_wake, stop_granted_computer_background_processes,
};
pub(crate) use self::mcp::{computer_mcp_config_get, computer_mcp_config_set, computer_mcp_test};
pub(crate) use self::pairing::{
    computer_add, computer_users, fill_computer_roster, list_computers, local_computer,
    normalize_pairing_workspace,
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
    UpdateOutcome, computer_apply_update, computer_set_update_policy, watch_update,
};
#[cfg(test)]
pub(crate) use self::view::computer_mcp_snapshot;
pub(crate) use self::view::computer_update_notices;
pub(crate) use self::view::{viewed_computer, viewed_computer_for};

use self::hosted::derived_hosted_workspace;
use self::pairing::{bots_on, replay_owned_computer};
#[cfg(test)]
use self::ssh::SshPause;

/// Normalizes one SSH Computer's default remote directory.
///
/// An empty value means the login directory. A non-empty value is a POSIX
/// absolute path with no control characters, `..`, unsafe component, or
/// unbounded length; the normalized spelling is what the record keeps.
pub(crate) use neha_bot::run::ssh_plan::normalize_ssh_workspace;
