//! Shared configuration value types owned by the Record domain.

/// The default Workspace archive idle-days value: archiving off.
pub const DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS: u32 = 0;

/// The largest accepted Workspace archive idle-days setting.
pub const MAX_WORKSPACE_ARCHIVE_IDLE_DAYS: u32 = 3_650;

/// Whether Hosted Computer Workspaces should be archived, and after how many
/// silent days.
///
/// `enabled` is false when the deployment keeps every Desktop awake with
/// `NEHA_WORKER_ALWAYS_ON`; an always-on deployment must neither archive a
/// Workspace nor schedule a wakeup to consider archiving it. `idle_days` is
/// zero when the feature is off, so the default configuration produces no
/// archive deadlines at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceArchivePolicy {
    /// Silent days before an eligible Workspace is due for archiving.
    pub idle_days: u32,
    /// False when the deployment keeps every Worker awake.
    pub enabled: bool,
}

impl Default for WorkspaceArchivePolicy {
    fn default() -> Self {
        Self {
            idle_days: DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS,
            enabled: true,
        }
    }
}

impl WorkspaceArchivePolicy {
    /// Returns whether archiving is configured to produce archive deadlines.
    #[must_use]
    pub const fn is_active(self) -> bool {
        self.enabled && self.idle_days > 0
    }
}
