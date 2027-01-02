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

/// Default `events` retention window in days (`NEHA_EVENT_RETENTION_DAYS`).
pub const DEFAULT_EVENT_RETENTION_DAYS: u32 = 7;

/// Largest accepted `events` retention window in days.
pub const MAX_EVENT_RETENTION_DAYS: u32 = 3_650;

/// Minimum tail of recent `events` retained regardless of event age.
pub const EVENT_RETENTION_MIN_EVENTS: i64 = 20_000;

/// Retention TTL (in days) for settled idempotency receipts in `commands`.
pub const COMMAND_TTL_DAYS: u32 = 7;

/// Retention TTL (in days) for external-channel inbound message receipts.
pub const CHANNEL_INBOUND_TTL_DAYS: u32 = 7;

/// Maximum rows deleted per bounded maintenance transaction.
pub const RETENTION_DELETE_BATCH_SIZE: i64 = 5_000;

/// Controls bounded background pruning of historical `events` rows.
///
/// When active (`retention_days > 0`), the retention task keeps the wider of
/// `retention_days` and [`EVENT_RETENTION_MIN_EVENTS`] events behind `last_seq`
/// (and never prunes past `last_seq`). Setting `retention_days = 0`
/// disables `events` pruning while leaving 7-day `commands` receipt TTL active.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventRetentionPolicy {
    /// Age threshold in days (`0` disables `events` pruning).
    pub retention_days: u32,
}

impl Default for EventRetentionPolicy {
    fn default() -> Self {
        Self {
            retention_days: DEFAULT_EVENT_RETENTION_DAYS,
        }
    }
}

impl EventRetentionPolicy {
    /// Returns whether background `events` retention pruning is enabled.
    #[must_use]
    pub const fn is_active(self) -> bool {
        self.retention_days > 0
    }
}
