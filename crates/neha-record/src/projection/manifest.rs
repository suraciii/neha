//! Projection trust for the canonical relational tables.
//!
//! Canonical SQL tables are the authoritative truth. On open a Space either
//! derives a fresh empty state, hydrates Hot `State` directly from those tables
//! at `last_seq` (`Trusted`), or refuses to open and asks the operator to
//! restore a backup (`Refuse`). Runtime replay, catch-up, and `seq0` rebuild
//! no longer exist.
//!
//! While `min_reader_version` is below
//! [`MARKER_RETIREMENT_SCHEMA_VERSION`], the writer still records the legacy
//! `projection_seq` / `hot_state_manifest_version` /
//! `max_authority_kind_version` markers so N-1 readers keep working during a
//! rolling upgrade. At or above that gate, writers stop maintaining all three
//! markers. Normal readers never read `hot_state_manifest_version` or
//! `max_authority_kind_version`; the only remaining marker read is the open
//! compatibility gate on `projection_seq`, which stops at the same gate.

use neha::seq::Seq;

pub const HOT_STATE_MANIFEST_VERSION: &str = "32";

/// The first schema release whose writers no longer maintain the legacy
/// projection markers. Once a database records `min_reader_version` at or above
/// this version, no live reader depends on `projection_seq`, so the open
/// compatibility gate stops checking it.
pub const MARKER_RETIREMENT_SCHEMA_VERSION: i64 = 78;

/// Whether legacy projection markers are no longer maintained for this reader
/// gate. A missing or malformed gate is parsed as `None` and keeps the legacy
/// writes enabled so rolling compatibility fails safe.
#[must_use]
pub fn projection_markers_retired(min_reader_version: Option<i64>) -> bool {
    min_reader_version.is_some_and(|version| version >= MARKER_RETIREMENT_SCHEMA_VERSION)
}

/// Lowest `hot_state_manifest_version` this build accepts without triggering a
/// seq0 rebuild.
///
/// Starting at manifest 32, `HOT_STATE_MANIFEST_VERSION` stays frozen at
/// `"32"` so rolling N / N-1 writers never downgrade markers or ping-pong
/// rebuilds (schema compatibility is gated by `min_reader_version`).
pub const MIN_COMPATIBLE_MANIFEST_VERSION: u32 = 32;

/// Returns whether a stored `hot_state_manifest_version` marker is compatible
/// with this build (canonical non-zero-padded ASCII digits representing a
/// version `>= 32`).
///
/// Kept for transfer archive compatibility; normal runtime reads no longer
/// consult the marker.
#[must_use]
pub fn manifest_version_compatible(manifest: Option<&str>) -> bool {
    let Some(text) = manifest else {
        return false;
    };
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    text.parse::<u32>()
        .is_ok_and(|version| version >= MIN_COMPATIBLE_MANIFEST_VERSION)
}

/// The greatest authority schema version understood by the v37/1 writer.
pub const MAX_AUTHORITY_KIND_VERSION: i64 = 36;

/// One active `runs` row read for Hot active-run `steps` hydration.
#[derive(Clone, Debug)]
pub struct StoredActiveRunChildrenRow {
    pub run_id: String,
    pub status: String,
    pub seq: i64,
    pub steps_json: String,
}

/// One active non-persistent `vault_requests` grant read for Hot
/// `State::vault_run_grants` hydration.
#[derive(Clone, Debug)]
pub struct StoredVaultRunGrantRow {
    pub run_id: String,
    pub entry_id: String,
}

/// Authoritative projection rows read inside one cold-open snapshot to hydrate
/// every Hot runtime, configuration, security, preference, consent, screen,
/// question, and active-run table without duplicating large collections
/// (`tasks`, `approvals`, `page_acls`, `memories`, `vault_requests`,
/// `vault_uses`) into Hot memory.
#[derive(Clone, Debug, Default)]
pub struct HotProjectionRows {
    pub active_runs: Vec<StoredActiveRunChildrenRow>,
    pub active_run_actions: Vec<crate::projection::ActionRow>,
    pub vault_run_grants: Vec<StoredVaultRunGrantRow>,
    pub bots: Vec<crate::projection::BotRow>,
    pub computers: Vec<crate::projection::ComputerRow>,
    pub computer_grants: Vec<crate::projection::ComputerGrantRow>,
    pub chats: Vec<crate::projection::ChatRow>,
    pub groups: Vec<crate::projection::GroupRow>,
    pub group_members: Vec<crate::projection::GroupMemberRow>,
    pub boards: Vec<crate::projection::BoardRow>,
    pub board_grants: Vec<crate::projection::BoardGrantRow>,
    pub automations: Vec<crate::projection::AutomationRow>,
    pub space_settings: Vec<crate::projection::SpaceSettingsRow>,
    pub space_users: Vec<crate::projection::SpaceUserRow>,
    pub providers: Vec<crate::projection::ProviderRow>,
    pub models: Vec<crate::projection::ModelRow>,
    pub approval_rules: Vec<crate::projection::ApprovalRuleRow>,
    pub skills: Vec<crate::projection::SkillRow>,
    pub mcps: Vec<crate::projection::McpRow>,
    pub plugins: Vec<crate::projection::PluginRow>,
    pub vault_entries: Vec<crate::projection::VaultEntryRow>,
    pub user_preferences: Vec<crate::projection::UserPreferenceRow>,
    pub notification_mutes: Vec<crate::projection::NotificationMuteRow>,
    pub approval_exceptions: Vec<crate::projection::ApprovalExceptionRow>,
    pub labs_overrides: Vec<crate::projection::LabsOverrideRow>,
    pub first_use_consents: Vec<crate::projection::FirstUseConsentRow>,
    pub script_run_consents: Vec<crate::projection::ScriptRunConsentRow>,
    pub owner_computer_consents: Vec<crate::projection::OwnerComputerConsentRow>,
    pub screen_generations: Vec<crate::projection::ScreenGenerationRow>,
    pub screen_moves: Vec<crate::projection::ScreenMoveRow>,
    pub active_run_records: Vec<crate::projection::ActiveRunRow>,
    pub active_run_entries: Vec<crate::projection::ActiveRunEntryRow>,
    pub active_questions: Vec<crate::projection::QuestionRow>,
}

/// A consistent snapshot of the cursor and required Hot SQL rows.
#[derive(Clone, Debug)]
pub struct ProjectionMetadata {
    pub last_seq: Seq,
    /// Highest pruned event sequence (`meta.floor_seq`, or `Seq::ZERO` when unpruned).
    pub floor_seq: Seq,
    /// Progress checkpoint from an interrupted offline projection rebuild
    /// (`meta.rebuild_cursor`).
    pub rebuild_cursor: Option<Seq>,
    /// Legacy `projection_seq` marker, consulted only by the open compatibility
    /// gate while `min_reader_version < MARKER_RETIREMENT_SCHEMA_VERSION`.
    pub projection_seq: Option<String>,
    /// Stored `min_reader_version`; `None` behaves like a pre-retirement reader
    /// so the compatibility gate stays active.
    pub min_reader_version: Option<i64>,
    pub hot_projections: Option<HotProjectionRows>,
    pub has_projection_rows: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionTrust {
    /// A brand-new Space has no events and no cache rows to distrust.
    Fresh,
    /// Canonical tables are authoritative and hydrate at `last_seq`.
    Trusted,
    /// Canonical tables cannot be trusted at `last_seq`; the operator must
    /// restore a backup.
    Refuse(String),
}

/// Result of validating canonical projection trust and hydrating Hot
/// [`crate::state::State`] from canonical SQL tables in a single pass.
pub enum HydratedProjectionTrust {
    /// A brand-new Space has no events and no cache rows to distrust.
    Fresh,
    /// Canonical tables hydrated at `last_seq`; the Hot [`crate::state::State`]
    /// is ready for adoption without decoding Hot rows a second time.
    Trusted(Box<crate::state::State>),
    /// Canonical tables cannot be trusted at `last_seq`; caller must refuse to
    /// open without clearing authoritative tables.
    Refuse(String),
}

impl ProjectionMetadata {
    pub fn trust(&self) -> ProjectionTrust {
        match self.trust_and_hydrate() {
            HydratedProjectionTrust::Fresh => ProjectionTrust::Fresh,
            HydratedProjectionTrust::Trusted(_) => ProjectionTrust::Trusted,
            HydratedProjectionTrust::Refuse(reason) => ProjectionTrust::Refuse(reason),
        }
    }

    fn trust_detail(&self, reason: String) -> String {
        if self.floor_seq > Seq::ZERO {
            format!(
                "saved history is pruned at floor_seq={}: {reason}",
                self.floor_seq.as_i64()
            )
        } else {
            reason
        }
    }

    fn fail_trust(&self, reason: String) -> HydratedProjectionTrust {
        HydratedProjectionTrust::Refuse(self.trust_detail(reason))
    }

    /// Runs the structural trust checks without decoding Hot entities.
    ///
    /// Offline export copies canonical SQL tables instead of adopting the live
    /// `State`, so it needs the same refusal conditions for an unfinished
    /// rebuild, a pruned shape, a fresh Space with saved rows, and the cursor
    /// compatibility gate without hydrating every Hot entity.
    pub fn trust_without_hydration(&self) -> ProjectionTrust {
        if self.floor_seq > self.last_seq {
            return ProjectionTrust::Refuse(self.trust_detail(format!(
                "floor_seq {} exceeds last_seq {}",
                self.floor_seq.as_i64(),
                self.last_seq.as_i64()
            )));
        }
        if self.rebuild_cursor.is_some() {
            return ProjectionTrust::Refuse(
                self.trust_detail("previous projection rebuild did not finish".to_owned()),
            );
        }
        if self.is_fresh_candidate() {
            return if self.has_projection_rows == Some(false) {
                ProjectionTrust::Fresh
            } else {
                ProjectionTrust::Refuse(
                    self.trust_detail(
                        "a new Space has saved rows without a saved cursor".to_owned(),
                    ),
                )
            };
        }
        match self.compatibility_gate() {
            Ok(()) => ProjectionTrust::Trusted,
            Err(reason) => ProjectionTrust::Refuse(self.trust_detail(reason)),
        }
    }

    /// Validates canonical trust and hydrates Hot [`crate::state::State`] from
    /// canonical SQL tables in a single pass.
    pub fn trust_and_hydrate(&self) -> HydratedProjectionTrust {
        if self.floor_seq > self.last_seq {
            return HydratedProjectionTrust::Refuse(format!(
                "floor_seq {} exceeds last_seq {}",
                self.floor_seq.as_i64(),
                self.last_seq.as_i64()
            ));
        }
        if self.rebuild_cursor.is_some() {
            return self.fail_trust("previous projection rebuild did not finish".to_owned());
        }
        if self.is_fresh_candidate() {
            return if self.has_projection_rows == Some(false) {
                HydratedProjectionTrust::Fresh
            } else {
                HydratedProjectionTrust::Refuse(
                    "a new Space has saved rows without a saved cursor".to_owned(),
                )
            };
        }
        let last_seq = match self.compatibility_gate() {
            Ok(()) => self.last_seq,
            Err(reason) => return self.fail_trust(reason),
        };
        let Some(hot_projections) = &self.hot_projections else {
            return self.fail_trust("required hot projection rows were not loaded".to_owned());
        };
        match crate::entities::hydrate_hot_state_checked(hot_projections, Some(last_seq)) {
            Ok(state) => HydratedProjectionTrust::Trusted(Box::new(state)),
            Err(reason) => self.fail_trust(reason),
        }
    }

    /// Compatibility checks are cheap. A failed check refuses the Space without
    /// decoding every entity or probing all fifteen projection tables.
    pub fn needs_cache_validation(&self) -> bool {
        self.floor_seq <= self.last_seq
            && self.rebuild_cursor.is_none()
            && (self.is_fresh_candidate() || self.compatibility_gate().is_ok())
    }

    /// Whether the cold-open snapshot must read the four Hot projection tables
    /// (`tasks`, `pages`, `approvals`, active `runs`).
    pub fn needs_hot_projections(&self) -> bool {
        self.needs_cache_validation() && !self.is_fresh_candidate()
    }

    pub fn needs_projection_presence(&self) -> bool {
        self.rebuild_cursor.is_none() && self.is_fresh_candidate()
    }

    fn is_fresh_candidate(&self) -> bool {
        self.last_seq == Seq::ZERO && self.floor_seq == Seq::ZERO && self.rebuild_cursor.is_none()
    }

    /// The single allowed legacy marker read: while an older reader may still
    /// open this database, `projection_seq` must certify the same cursor as
    /// `last_seq`. Once every reader is at
    /// [`MARKER_RETIREMENT_SCHEMA_VERSION`] or newer, writers stop maintaining
    /// the markers and this check stops.
    pub fn compatibility_gate(&self) -> Result<(), String> {
        if self.last_seq == Seq::ZERO {
            return Ok(());
        }
        if projection_markers_retired(self.min_reader_version) {
            return Ok(());
        }
        let Some(marker) = self.projection_seq.as_deref() else {
            return Err("the saved state cursor is missing".to_owned());
        };
        let Some(projection_seq) = parse_seq(marker) else {
            return Err("the saved state cursor is unreadable".to_owned());
        };
        if projection_seq > self.last_seq {
            return Err(format!(
                "the saved state cursor {projection_seq:?} is ahead of last_seq {:?}",
                self.last_seq,
            ));
        }
        if projection_seq < self.floor_seq {
            return Err(format!(
                "the saved state cursor {projection_seq:?} is behind pruned floor_seq {:?}",
                self.floor_seq,
            ));
        }
        if projection_seq != self.last_seq {
            return Err(format!(
                "the saved state cursor {projection_seq:?} does not match last_seq {:?}",
                self.last_seq,
            ));
        }
        Ok(())
    }
}

fn parse_seq(text: &str) -> Option<Seq> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok().and_then(Seq::from_i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::SpaceSettingsRow;
    use crate::state::State;

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn hot_settings(updated_seq: i64) -> HotProjectionRows {
        let base = State::default();
        let mut row = SpaceSettingsRow::from_state(&base, Seq::ZERO).unwrap();
        row.updated_seq = updated_seq;
        HotProjectionRows {
            space_settings: vec![row],
            ..HotProjectionRows::default()
        }
    }

    fn metadata(last: i64, marker: Option<&str>, min_reader: Option<i64>) -> ProjectionMetadata {
        ProjectionMetadata {
            last_seq: seq(last),
            floor_seq: Seq::ZERO,
            rebuild_cursor: None,
            projection_seq: marker.map(str::to_owned),
            min_reader_version: min_reader,
            hot_projections: Some(hot_settings(last)),
            has_projection_rows: None,
        }
    }

    #[test]
    fn fresh_spaces_need_no_rows_and_no_cursor() {
        let fresh = ProjectionMetadata {
            last_seq: Seq::ZERO,
            floor_seq: Seq::ZERO,
            rebuild_cursor: None,
            projection_seq: None,
            min_reader_version: Some(77),
            hot_projections: None,
            has_projection_rows: Some(false),
        };
        assert_eq!(fresh.trust(), ProjectionTrust::Fresh);
        assert!(fresh.needs_projection_presence());
        assert!(!fresh.needs_hot_projections());

        let rows_without_cursor = ProjectionMetadata {
            has_projection_rows: Some(true),
            ..fresh
        };
        assert!(matches!(
            rows_without_cursor.trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("saved rows")
        ));
    }

    #[test]
    fn legacy_readers_require_the_cursor_marker_to_match_last_seq() {
        assert!(matches!(
            metadata(5, None, None).trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("cursor is missing")
        ));
        assert!(matches!(
            metadata(5, Some("4"), Some(77)).trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("does not match last_seq")
        ));
        assert!(matches!(
            metadata(5, Some("6"), Some(77)).trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("ahead of last_seq")
        ));
        assert!(matches!(
            metadata(5, Some("broken"), Some(77)).trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("unreadable")
        ));
        assert_eq!(
            metadata(5, Some("5"), Some(77)).trust(),
            ProjectionTrust::Trusted
        );
        assert!(metadata(5, Some("5"), Some(77)).needs_hot_projections());
    }

    #[test]
    fn retired_markers_are_not_read_once_min_reader_reaches_retirement() {
        assert_eq!(
            metadata(5, None, Some(MARKER_RETIREMENT_SCHEMA_VERSION)).trust(),
            ProjectionTrust::Trusted
        );
        assert_eq!(
            metadata(5, Some("1"), Some(MARKER_RETIREMENT_SCHEMA_VERSION)).trust(),
            ProjectionTrust::Trusted
        );
        assert_eq!(
            metadata(5, Some("broken"), Some(MARKER_RETIREMENT_SCHEMA_VERSION)).trust(),
            ProjectionTrust::Trusted
        );
    }

    #[test]
    fn unfinished_rebuilds_and_bad_floors_refuse_open() {
        let unfinished = ProjectionMetadata {
            rebuild_cursor: Some(seq(3)),
            ..metadata(5, Some("5"), Some(77))
        };
        assert!(matches!(
            unfinished.trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("did not finish")
        ));
        assert!(!unfinished.needs_cache_validation());
        let pruned = ProjectionMetadata {
            floor_seq: seq(4),
            ..unfinished
        };
        assert!(matches!(
            pruned.trust(),
            ProjectionTrust::Refuse(reason)
                if reason.contains("floor_seq=4") && reason.contains("did not finish")
        ));

        let bad_floor = ProjectionMetadata {
            floor_seq: seq(6),
            ..metadata(5, Some("5"), Some(77))
        };
        assert!(matches!(
            bad_floor.trust(),
            ProjectionTrust::Refuse(reason) if reason.contains("exceeds last_seq")
        ));
    }

    #[test]
    fn hydration_validates_rows_at_last_seq() {
        let valid = metadata(5, Some("5"), Some(77));
        assert!(matches!(
            valid.trust_and_hydrate(),
            HydratedProjectionTrust::Trusted(_)
        ));

        let missing = ProjectionMetadata {
            hot_projections: Some(HotProjectionRows::default()),
            ..valid.clone()
        };
        assert!(matches!(
            missing.trust_and_hydrate(),
            HydratedProjectionTrust::Refuse(reason) if reason.contains("space_settings")
        ));

        let ahead = ProjectionMetadata {
            hot_projections: Some(hot_settings(6)),
            ..valid
        };
        assert!(matches!(
            ahead.trust_and_hydrate(),
            HydratedProjectionTrust::Refuse(reason) if reason.contains("ahead of last_seq")
        ));
    }

    #[test]
    fn manifest_version_compatibility_rejects_legacy_markers() {
        assert!(manifest_version_compatible(Some("32")));
        assert!(manifest_version_compatible(Some("33")));
        assert!(!manifest_version_compatible(Some("31")));
        assert!(!manifest_version_compatible(Some("032")));
        assert!(!manifest_version_compatible(Some("+32")));
        assert!(!manifest_version_compatible(Some("")));
        assert!(!manifest_version_compatible(Some("broken")));
        assert!(!manifest_version_compatible(None));
    }
}
