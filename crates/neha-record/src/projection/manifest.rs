//! Trust markers for the rebuildable entity and projection read models.
//!
//! The writer manifest identifies the DTO layout and canonical projection
//! schema a Space's cache was written for. A Space refuses a marker below
//! [`MIN_COMPATIBLE_MANIFEST_VERSION`] and rebuilds its projections once; an
//! upgraded Space holding an older marker never serves stale cache rows.
//!
//! Manifest version compatibility is enforced alongside `min_reader_version`
//! so rolling N / N-1 writers stay compatible without downgrading markers or
//! triggering ping-pong rebuilds.

use std::collections::{BTreeMap, BTreeSet};

use neha::id::Id;
use neha::seq::Seq;

pub const HOT_STATE_MANIFEST_VERSION: &str = "32";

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

/// Returns the fail-closed error for untrusted projections on a backend that
/// retired runtime seq0 rebuild.
#[must_use]
pub fn runtime_rebuild_refused(reason: &str) -> crate::store::StoreError {
    crate::store::StoreError::Corrupt(format!(
        "cannot rebuild projections from seq0 at runtime on this backend: {reason}"
    ))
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
    pub standing_works: Vec<crate::projection::StandingWorkRow>,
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

/// A consistent snapshot of the cursor, trust markers, and required Hot SQL rows.
#[derive(Clone, Debug)]
pub struct ProjectionMetadata {
    pub last_seq: Seq,
    /// Highest pruned event sequence (`meta.floor_seq`, or `Seq::ZERO` when unpruned).
    pub floor_seq: Seq,
    /// Progress checkpoint from an interrupted multi-batch rebuild (`meta.rebuild_cursor`).
    pub rebuild_cursor: Option<Seq>,
    pub projection_seq: Option<String>,
    pub manifest_version: Option<String>,
    pub max_authority_kind_version: Option<String>,
    pub hot_projections: Option<HotProjectionRows>,
    pub has_projection_rows: Option<bool>,
    /// Bot folder names ever reserved in this Space, kept beside the
    /// projection marker (existing `meta` table, no schema change).
    pub used_bot_workspace_dirs: Vec<String>,
    /// Bot folder names reserved per Computer (`meta.used_bot_workspace_dirs_by_computer`).
    ///
    /// Absent on a record written before per-Computer tracking; the live Bots
    /// and the flat names above then keep the old Space-wide collision rules.
    pub used_bot_workspace_dirs_by_computer: BTreeMap<Id, BTreeSet<String>>,
    /// The last Bot that reserved each folder per Computer
    /// (`meta.used_bot_workspace_dir_owners_by_computer`).
    pub used_bot_workspace_dir_owners_by_computer: BTreeMap<Id, BTreeMap<String, Id>>,
    /// The projection cursor at which the per-Computer folder map and owner
    /// history were last known complete (`meta.used_bot_workspace_dirs_complete_seq`).
    ///
    /// N-1 writers do not advance this watermark, even when they move or
    /// delete a Bot and only update the flat list. A missing or lower value
    /// means the flat names may have history the per-Computer maps cannot
    /// prove, so hydration reserves them conservatively over existing
    /// Computers.
    pub used_bot_workspace_dirs_complete_seq: Option<Seq>,
    /// Highest rule sequence covered by a completed legacy Computer MCP rule
    /// repair pass (`meta.legacy_computer_mcp_rules_repaired_seq`).
    ///
    /// [`crate::store::ProjectedStore::open`] captures this watermark from its
    /// single `projection_metadata()` read; once present, Space startup's
    /// legacy-rule repair trusts that completed pass and skips the scan (and
    /// its approvals query) entirely.
    pub legacy_computer_mcp_rules_repaired_seq: Option<Seq>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionTrust {
    /// A brand-new Space has no events and no cache rows to distrust.
    Fresh,
    /// Markers and entity rows match `last_seq`.
    Trusted,
    /// Markers and entity rows are valid at `from_seq` (`floor_seq <= from_seq < last_seq`);
    /// caller hydrates at `from_seq` and incrementally replays `(from_seq + 1)..=last_seq`.
    CatchUp(Seq),
    /// Trust failed while `floor_seq == 0`; a backend that permits runtime
    /// rebuild may rebuild projections from seq0, while a backend that requires
    /// canonical trust fails closed.
    Rebuild(String),
    /// Trust failed after event pruning (`floor_seq > 0`); seq0 rebuild is forbidden.
    Corrupt(String),
}

/// Result of validating projection trust markers and hydrating Hot [`crate::state::State`]
/// from canonical SQL tables in a single pass.
pub enum HydratedProjectionTrust {
    /// A brand-new Space has no events and no cache rows to distrust.
    Fresh,
    /// Markers and Hot rows are valid at `last_seq`; the hydrated Hot [`crate::state::State`]
    /// is ready for adoption without decoding Hot rows a second time.
    Trusted(Box<crate::state::State>),
    /// Markers and Hot rows are valid at `from_seq` (`floor_seq <= from_seq < last_seq`);
    /// caller incrementally replays `(from_seq + 1)..=last_seq` over `state`.
    CatchUp {
        state: Box<crate::state::State>,
        from_seq: Seq,
    },
    /// Trust failed while `floor_seq == 0`; caller must rebuild projections from seq0.
    Rebuild(String),
    /// Trust failed after event pruning (`floor_seq > 0`); seq0 rebuild is forbidden
    /// and the caller must fail closed without clearing authoritative tables.
    Corrupt(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarkerCursor {
    Exact(Seq),
    CatchUp(Seq),
}

impl MarkerCursor {
    fn seq(self) -> Seq {
        match self {
            Self::Exact(seq) | Self::CatchUp(seq) => seq,
        }
    }
}

impl ProjectionMetadata {
    pub fn trust(&self, build_schema_version: i64) -> ProjectionTrust {
        match self.trust_and_hydrate(build_schema_version) {
            HydratedProjectionTrust::Fresh => ProjectionTrust::Fresh,
            HydratedProjectionTrust::Trusted(_) => ProjectionTrust::Trusted,
            HydratedProjectionTrust::CatchUp { from_seq, .. } => ProjectionTrust::CatchUp(from_seq),
            HydratedProjectionTrust::Rebuild(reason) => ProjectionTrust::Rebuild(reason),
            HydratedProjectionTrust::Corrupt(reason) => ProjectionTrust::Corrupt(reason),
        }
    }

    fn fail_trust(&self, reason: String) -> HydratedProjectionTrust {
        if self.floor_seq > Seq::ZERO {
            HydratedProjectionTrust::Corrupt(format!(
                "cannot rebuild projections from seq0 after event pruning (floor_seq={}): {reason}",
                self.floor_seq.as_i64()
            ))
        } else {
            HydratedProjectionTrust::Rebuild(reason)
        }
    }

    /// Validates trust markers and hydrates Hot [`crate::state::State`] from
    /// canonical SQL tables in a single pass.
    pub fn trust_and_hydrate(&self, build_schema_version: i64) -> HydratedProjectionTrust {
        if self.floor_seq > self.last_seq {
            return HydratedProjectionTrust::Corrupt(format!(
                "floor_seq {} exceeds last_seq {}",
                self.floor_seq.as_i64(),
                self.last_seq.as_i64()
            ));
        }
        if self.rebuild_cursor.is_some() {
            return self.fail_trust("previous projection rebuild did not finish".to_owned());
        }
        let fresh_candidate = self.is_fresh_candidate();
        if fresh_candidate {
            return if self.has_projection_rows == Some(false) {
                HydratedProjectionTrust::Fresh
            } else {
                HydratedProjectionTrust::Rebuild(
                    "a seq0 Space has cache rows but no trust marker".to_owned(),
                )
            };
        }
        let cursor = match self.marker_cursor(build_schema_version) {
            Ok(cursor) => cursor,
            Err(reason) => return self.fail_trust(reason),
        };
        let Some(hot_projections) = &self.hot_projections else {
            return self.fail_trust("required hot projection rows were not loaded".to_owned());
        };
        match crate::entities::hydrate_hot_state_checked(hot_projections, Some(cursor.seq())) {
            Ok(mut state) => {
                // A record written before per-Computer folder metadata (or
                // after only the map was introduced) has no complete
                // provenance: its flat names may have belonged to a former
                // Computer of a Bot that moved away. Re-expand them across
                // the existing Computers instead of letting a live Bot's
                // current Computer claim the name away from that history.
                let legacy_workspace_reservations =
                    self.used_bot_workspace_dirs_complete_seq != Some(cursor.seq())
                        || self.used_bot_workspace_dirs_by_computer.is_empty()
                        || self.used_bot_workspace_dir_owners_by_computer.is_empty()
                        || self.used_bot_workspace_dirs.iter().any(|directory| {
                            let in_map = self.used_bot_workspace_dirs_by_computer.values().any(
                                |directories| {
                                    directories
                                        .iter()
                                        .any(|stored| stored.eq_ignore_ascii_case(directory))
                                },
                            );
                            let in_owners = self
                                .used_bot_workspace_dir_owners_by_computer
                                .values()
                                .any(|owners| {
                                    owners
                                        .keys()
                                        .any(|stored| stored.eq_ignore_ascii_case(directory))
                                });
                            !in_map || !in_owners
                        })
                        || state.bots.values().any(|bot| {
                            let folder = bot.effective_workspace_dir();
                            let folder = folder.as_ref();
                            let on_map = self
                                .used_bot_workspace_dirs_by_computer
                                .get(&bot.computer)
                                .is_some_and(|directories| {
                                    directories
                                        .iter()
                                        .any(|stored| stored.eq_ignore_ascii_case(folder))
                                });
                            let owner_here = self
                                .used_bot_workspace_dir_owners_by_computer
                                .get(&bot.computer)
                                .is_some_and(|owners| {
                                    owners.iter().any(|(stored, owner)| {
                                        stored.eq_ignore_ascii_case(folder) && *owner == bot.id
                                    })
                                });
                            !on_map || !owner_here
                        });
                for directory in &self.used_bot_workspace_dirs {
                    state
                        .used_bot_workspace_dirs
                        .insert(directory.to_ascii_lowercase());
                }
                for (computer, directories) in &self.used_bot_workspace_dirs_by_computer {
                    state
                        .used_bot_workspace_dirs_by_computer
                        .entry(*computer)
                        .or_default()
                        .extend(
                            directories
                                .iter()
                                .map(|directory| directory.to_ascii_lowercase()),
                        );
                }
                for (computer, owners) in &self.used_bot_workspace_dir_owners_by_computer {
                    state
                        .used_bot_workspace_dir_owners_by_computer
                        .entry(*computer)
                        .or_default()
                        .extend(
                            owners
                                .iter()
                                .map(|(directory, bot)| (directory.to_ascii_lowercase(), *bot)),
                        );
                }
                for bot in state.bots.values() {
                    let folder = bot.effective_workspace_dir().to_ascii_lowercase();
                    state.used_bot_workspace_dirs.insert(folder.clone());
                    state
                        .used_bot_workspace_dirs_by_computer
                        .entry(bot.computer)
                        .or_default()
                        .insert(folder);
                    state
                        .used_bot_workspace_dir_owners_by_computer
                        .entry(bot.computer)
                        .or_default()
                        .insert(bot.effective_workspace_dir().to_ascii_lowercase(), bot.id);
                }
                if legacy_workspace_reservations {
                    state.reserve_legacy_bot_workspace_dirs();
                }
                match cursor {
                    MarkerCursor::Exact(_) => HydratedProjectionTrust::Trusted(Box::new(state)),
                    MarkerCursor::CatchUp(from_seq) => HydratedProjectionTrust::CatchUp {
                        state: Box::new(state),
                        from_seq,
                    },
                }
            }
            Err(reason) => self.fail_trust(reason),
        }
    }

    /// Marker checks are cheap and authoritative. A failed marker sends the
    /// Space straight to rebuild (or fail-closed corruption when pruned) without
    /// decoding every entity or probing all fifteen projection tables.
    pub fn needs_cache_validation(&self, build_schema_version: i64) -> bool {
        self.floor_seq <= self.last_seq
            && self.rebuild_cursor.is_none()
            && (self.is_fresh_candidate() || self.marker_cursor(build_schema_version).is_ok())
    }

    /// Whether the cold-open snapshot must read the four Hot projection tables
    /// (`tasks`, `pages`, `approvals`, active `runs`).
    pub fn needs_hot_projections(&self, build_schema_version: i64) -> bool {
        self.needs_cache_validation(build_schema_version) && !self.is_fresh_candidate()
    }

    pub fn needs_projection_presence(&self) -> bool {
        self.rebuild_cursor.is_none() && self.is_fresh_candidate()
    }

    fn is_fresh_candidate(&self) -> bool {
        self.last_seq == Seq::ZERO
            && self.floor_seq == Seq::ZERO
            && self.rebuild_cursor.is_none()
            && self.projection_seq.is_none()
            && self.manifest_version.is_none()
            && self.max_authority_kind_version.is_none()
    }

    fn marker_cursor(&self, build_schema_version: i64) -> Result<MarkerCursor, String> {
        let Some(marker) = self.projection_seq.as_deref() else {
            return Err("projection_seq is missing".to_owned());
        };
        let Some(projection_seq) = parse_seq(marker) else {
            return Err("projection_seq is not a valid cursor".to_owned());
        };
        if projection_seq > self.last_seq {
            return Err(format!(
                "projection_seq {projection_seq:?} is ahead of last_seq {:?}",
                self.last_seq
            ));
        }
        if projection_seq < self.floor_seq {
            return Err(format!(
                "projection_seq {projection_seq:?} is behind pruned floor_seq {:?}",
                self.floor_seq
            ));
        }
        if projection_seq == Seq::ZERO && self.last_seq > Seq::ZERO {
            return Err(format!(
                "projection_seq {projection_seq:?} does not match last_seq {:?}",
                self.last_seq
            ));
        }
        if !manifest_version_compatible(self.manifest_version.as_deref()) {
            return Err("hot_state_manifest_version is missing or unsupported".to_owned());
        }
        let Some(authority) = self.max_authority_kind_version.as_deref() else {
            return Err("max_authority_kind_version is missing".to_owned());
        };
        let Ok(authority) = authority.parse::<i64>() else {
            return Err("max_authority_kind_version is not a number".to_owned());
        };
        if authority < 0 || authority > build_schema_version {
            return Err(
                "max_authority_kind_version is outside this build's supported range".to_owned(),
            );
        }
        if projection_seq == self.last_seq {
            Ok(MarkerCursor::Exact(projection_seq))
        } else {
            Ok(MarkerCursor::CatchUp(projection_seq))
        }
    }
}

/// A planned append may start only at the cursor and a compatible manifest the
/// marker certifies. A missing marker is acceptable only for a brand-new seq0 Space.
///
/// The manifest check rejects pre-32 legacy projections while allowing rolling
/// N / N-1 writers sharing `>= MIN_COMPATIBLE_MANIFEST_VERSION` to append
/// without rebuild ping-pong.
#[cfg_attr(feature = "test-support", allow(dead_code))]
pub fn validate_append_marker(
    marker: Option<&str>,
    manifest: Option<&str>,
    expected_seq: Seq,
) -> Result<(), String> {
    validate_append_marker_with(marker, manifest, expected_seq, manifest_version_compatible)
}

#[cfg(test)]
fn validate_append_marker_at_version(
    marker: Option<&str>,
    manifest: Option<&str>,
    expected_seq: Seq,
    supported: &str,
) -> Result<(), String> {
    validate_append_marker_with(marker, manifest, expected_seq, |actual| {
        actual == Some(supported)
    })
}

fn validate_append_marker_with(
    marker: Option<&str>,
    manifest: Option<&str>,
    expected_seq: Seq,
    manifest_ok: impl FnOnce(Option<&str>) -> bool,
) -> Result<(), String> {
    match marker {
        None if expected_seq == Seq::ZERO && manifest.is_none() => Ok(()),
        None if expected_seq == Seq::ZERO => Err(
            "hot_state_manifest_version exists without projection_seq; restart to rebuild projections"
                .to_owned(),
        ),
        None => Err(format!(
            "projection_seq is missing at cursor {expected_seq:?}; restart to rebuild projections"
        )),
        Some(marker) => {
            let seq = parse_seq(marker).ok_or_else(|| {
                "projection_seq is corrupt; restart to rebuild projections".to_owned()
            })?;
            if seq != expected_seq {
                return Err(format!(
                    "projection_seq {seq:?} does not match cursor {expected_seq:?}; restart to rebuild projections"
                ));
            }
            if !manifest_ok(manifest) {
                return Err(
                    "hot_state_manifest_version is missing or older than this writer; restart to rebuild projections"
                        .to_owned(),
                );
            }
            Ok(())
        }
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

    #[test]
    fn append_marker_requires_the_certified_cursor() {
        let manifest = Some(HOT_STATE_MANIFEST_VERSION);
        assert!(validate_append_marker(None, None, Seq::ZERO).is_ok());
        assert!(validate_append_marker(Some("0"), manifest, Seq::ZERO).is_ok());
        assert!(validate_append_marker(Some("1"), manifest, Seq::from_i64(1).unwrap()).is_ok());
        assert!(validate_append_marker(None, manifest, Seq::from_i64(1).unwrap()).is_err());
        assert!(validate_append_marker(Some("0"), manifest, Seq::from_i64(1).unwrap()).is_err());
        assert!(validate_append_marker(Some("2"), manifest, Seq::from_i64(1).unwrap()).is_err());
        assert!(
            validate_append_marker(Some("broken"), manifest, Seq::from_i64(1).unwrap()).is_err()
        );
    }

    #[test]
    fn a_manifest_nine_writer_refuses_a_manifest_ten_marker() {
        let one = Seq::from_i64(1).unwrap();
        assert!(
            validate_append_marker_at_version(Some("1"), Some("10"), one, "9").is_err(),
            "the N-1 writer must refuse the append and rebuild"
        );
        assert!(validate_append_marker_at_version(Some("1"), Some("9"), one, "9").is_ok());
    }

    #[test]
    fn an_older_manifest_cannot_be_resigned_by_this_writer() {
        let one = Seq::from_i64(1).unwrap();
        for manifest in [
            None,
            Some("1"),
            Some("2"),
            Some("3"),
            Some("4"),
            Some("5"),
            Some("6"),
            Some("7"),
            Some("8"),
            Some("9"),
        ] {
            assert!(
                validate_append_marker(Some("1"), manifest, one).is_err(),
                "{manifest:?}"
            );
        }
        // A fresh seq0 Space has no manifest yet; a partial marker triple is
        // still untrusted because the projection provenance is unknown.
        assert!(validate_append_marker(None, Some(HOT_STATE_MANIFEST_VERSION), Seq::ZERO).is_err());
    }

    #[test]
    fn bad_markers_rebuild_without_loading_required_cache_rows() {
        for marker in [None, Some("0"), Some("2"), Some("broken")] {
            let metadata = ProjectionMetadata {
                last_seq: Seq::from_i64(1).unwrap(),
                floor_seq: Seq::ZERO,
                rebuild_cursor: None,
                projection_seq: marker.map(str::to_owned),
                manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
                max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
                hot_projections: None,
                has_projection_rows: None,
                used_bot_workspace_dirs: Vec::new(),
                used_bot_workspace_dirs_by_computer: BTreeMap::new(),
                used_bot_workspace_dir_owners_by_computer: BTreeMap::new(),
                used_bot_workspace_dirs_complete_seq: None,
                legacy_computer_mcp_rules_repaired_seq: None,
            };
            assert!(
                !metadata.needs_cache_validation(MAX_AUTHORITY_KIND_VERSION),
                "{marker:?}"
            );
            assert!(
                !metadata.needs_hot_projections(MAX_AUTHORITY_KIND_VERSION),
                "{marker:?}"
            );
            assert!(
                matches!(
                    metadata.trust(MAX_AUTHORITY_KIND_VERSION),
                    ProjectionTrust::Rebuild(_)
                ),
                "{marker:?}"
            );
        }
    }

    #[test]
    fn hydrating_a_legacy_record_reserves_a_moved_bot_folder_on_its_former_computer() {
        use crate::projection::{BotRow, ComputerRow, SpaceSettingsRow};
        use crate::state::State;

        let owner = neha::id::Id::new();
        let first = neha::id::Id::new();
        let second = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let make_event = |kind, data, at_seq: i64| neha::record::Event {
            seq: Seq::from_i64(at_seq).unwrap(),
            kind,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author: neha::record::Author::User(owner),
            acting: None,
            command: Some(neha::id::Id::new()),
            data,
        };
        let mut state = State::default();
        for (computer, seq, name) in [(first, 1, "First"), (second, 2, "Second")] {
            state
                .apply(&make_event(
                    neha::record::EventKind::ComputerCreated,
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": format!("/tmp/{name}"),
                        "name": name,
                        "sharing": "shared",
                    }),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&make_event(
                neha::record::EventKind::BotCreated,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": second,
                    "chat": neha::id::Id::new(),
                    "workspace_dir": "Scout",
                }),
                3,
            ))
            .unwrap();
        // Only the legacy flat reservation survives this old record: the Bot
        // has since moved to `second` and no per-Computer marker exists.
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&state, Seq::ZERO).unwrap()],
            computers: state
                .computers
                .values()
                .map(ComputerRow::from_view)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            bots: state
                .bots
                .values()
                .map(BotRow::from_view)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            ..HotProjectionRows::default()
        };
        let metadata = ProjectionMetadata {
            last_seq: Seq::from_i64(3).unwrap(),
            floor_seq: Seq::ZERO,
            rebuild_cursor: None,
            projection_seq: Some("3".to_owned()),
            manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
            max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
            hot_projections: Some(hot),
            has_projection_rows: Some(true),
            used_bot_workspace_dirs: vec!["Scout".to_owned()],
            used_bot_workspace_dirs_by_computer: BTreeMap::new(),
            used_bot_workspace_dir_owners_by_computer: BTreeMap::new(),
            used_bot_workspace_dirs_complete_seq: None,
            legacy_computer_mcp_rules_repaired_seq: None,
        };
        let HydratedProjectionTrust::Trusted(state) =
            metadata.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION)
        else {
            panic!("the legacy record should hydrate");
        };
        assert!(
            state
                .used_bot_workspace_dirs_for_computer(first)
                .contains("scout"),
            "the moved Bot's former Computer must reserve its folder"
        );
        assert_eq!(state.workspace_folder_owner(first, "scout"), Some(bot));
    }

    #[test]
    fn hydrating_a_mixed_n_minus_one_record_reserves_an_unrecorded_bot_folder() {
        use crate::projection::{BotRow, ComputerRow, SpaceSettingsRow};
        use crate::state::State;

        let owner = neha::id::Id::new();
        let first = neha::id::Id::new();
        let second = neha::id::Id::new();
        let known_bot = neha::id::Id::new();
        let legacy_bot = neha::id::Id::new();
        let make_event = |kind, data, at_seq: i64| neha::record::Event {
            seq: Seq::from_i64(at_seq).unwrap(),
            kind,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author: neha::record::Author::User(owner),
            acting: None,
            command: Some(neha::id::Id::new()),
            data,
        };
        let mut state = State::default();
        for (computer, seq, name) in [(first, 1, "First"), (second, 2, "Second")] {
            state
                .apply(&make_event(
                    neha::record::EventKind::ComputerCreated,
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": format!("/tmp/{name}"),
                        "name": name,
                        "sharing": "shared",
                    }),
                    seq,
                ))
                .unwrap();
        }
        // Another new-version Bot made both per-Computer maps nonempty before
        // an N-1 Pod created the legacy Bot on `second`.
        for (bot, name, folder, seq) in [
            (known_bot, "Other", "Other", 3),
            (legacy_bot, "Scout", "Scout", 4),
        ] {
            state
                .apply(&make_event(
                    neha::record::EventKind::BotCreated,
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": name,
                        "computer": second,
                        "chat": neha::id::Id::new(),
                        "workspace_dir": folder,
                    }),
                    seq,
                ))
                .unwrap();
        }
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&state, Seq::ZERO).unwrap()],
            computers: state
                .computers
                .values()
                .map(ComputerRow::from_view)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            bots: state
                .bots
                .values()
                .map(BotRow::from_view)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            ..HotProjectionRows::default()
        };
        let second_map = BTreeSet::from(["other".to_owned()]);
        let second_owners = BTreeMap::from([("other".to_owned(), known_bot)]);
        let metadata = ProjectionMetadata {
            last_seq: Seq::from_i64(4).unwrap(),
            floor_seq: Seq::ZERO,
            rebuild_cursor: None,
            projection_seq: Some("4".to_owned()),
            manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
            max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
            hot_projections: Some(hot),
            has_projection_rows: Some(true),
            used_bot_workspace_dirs: vec!["Other".to_owned(), "Scout".to_owned()],
            used_bot_workspace_dirs_by_computer: BTreeMap::from([(second, second_map)]),
            used_bot_workspace_dir_owners_by_computer: BTreeMap::from([(second, second_owners)]),
            used_bot_workspace_dirs_complete_seq: None,
            legacy_computer_mcp_rules_repaired_seq: None,
        };
        let HydratedProjectionTrust::Trusted(state) =
            metadata.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION)
        else {
            panic!("the mixed-version record should hydrate");
        };
        assert!(
            state
                .used_bot_workspace_dirs_for_computer(first)
                .contains("scout"),
            "a flat name missing from otherwise nonempty markers must stay reserved on existing Computers"
        );
        assert_eq!(
            state.workspace_folder_owner(first, "scout"),
            Some(legacy_bot)
        );
        assert!(
            state
                .used_bot_workspace_dirs_for_computer(first)
                .contains("other")
        );
    }

    #[test]
    fn hydrating_complete_markers_does_not_expand_legacy_names_onto_a_later_computer() {
        use crate::projection::{BotRow, ComputerRow, SpaceSettingsRow};
        use crate::state::State;

        let owner = neha::id::Id::new();
        let first = neha::id::Id::new();
        let second = neha::id::Id::new();
        let fresh = neha::id::Id::new();
        let other_bot = neha::id::Id::new();
        let scout_bot = neha::id::Id::new();
        let make_event = |kind, data, at_seq: i64| neha::record::Event {
            seq: Seq::from_i64(at_seq).unwrap(),
            kind,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author: neha::record::Author::User(owner),
            acting: None,
            command: Some(neha::id::Id::new()),
            data,
        };
        let mut state = State::default();
        for (computer, seq, name) in [
            (first, 1, "First"),
            (second, 2, "Second"),
            (fresh, 3, "Fresh"),
        ] {
            state
                .apply(&make_event(
                    neha::record::EventKind::ComputerCreated,
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": format!("/tmp/{name}"),
                        "name": name,
                        "sharing": "shared",
                    }),
                    seq,
                ))
                .unwrap();
        }
        for (bot, name, folder, seq) in [
            (other_bot, "Other", "Other", 4),
            (scout_bot, "Scout", "Scout", 5),
        ] {
            state
                .apply(&make_event(
                    neha::record::EventKind::BotCreated,
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": name,
                        "computer": second,
                        "chat": neha::id::Id::new(),
                        "workspace_dir": folder,
                    }),
                    seq,
                ))
                .unwrap();
        }
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&state, Seq::ZERO).unwrap()],
            computers: state
                .computers
                .values()
                .map(ComputerRow::from_view)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            bots: state
                .bots
                .values()
                .map(BotRow::from_view)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            ..HotProjectionRows::default()
        };
        let metadata = ProjectionMetadata {
            last_seq: Seq::from_i64(5).unwrap(),
            floor_seq: Seq::ZERO,
            rebuild_cursor: None,
            projection_seq: Some("5".to_owned()),
            manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
            max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
            hot_projections: Some(hot),
            has_projection_rows: Some(true),
            used_bot_workspace_dirs: vec!["Other".to_owned(), "Scout".to_owned()],
            used_bot_workspace_dirs_by_computer: BTreeMap::from([(
                second,
                BTreeSet::from(["other".to_owned(), "scout".to_owned()]),
            )]),
            used_bot_workspace_dir_owners_by_computer: BTreeMap::from([(
                second,
                BTreeMap::from([
                    ("other".to_owned(), other_bot),
                    ("scout".to_owned(), scout_bot),
                ]),
            )]),
            used_bot_workspace_dirs_complete_seq: Some(Seq::from_i64(5).unwrap()),
            legacy_computer_mcp_rules_repaired_seq: None,
        };
        let stale = ProjectionMetadata {
            used_bot_workspace_dirs_complete_seq: Some(Seq::from_i64(4).unwrap()),
            ..metadata.clone()
        };
        let HydratedProjectionTrust::Trusted(state) =
            metadata.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION)
        else {
            panic!("the complete record should hydrate");
        };
        for computer in [first, fresh] {
            assert!(
                !state
                    .used_bot_workspace_dirs_for_computer(computer)
                    .contains("scout"),
                "a complete marker must not expand Scout onto an unused Computer"
            );
            assert!(
                !state
                    .used_bot_workspace_dirs_for_computer(computer)
                    .contains("other")
            );
        }
        // A lagging watermark means an N-1 writer may have moved or deleted
        // the Bot through a Computer that the raw maps already contain. Even
        // with complete-looking maps,hydration must reserve the flat names on
        // every existing Computer until a new Pod persists the repaired maps.
        let HydratedProjectionTrust::Trusted(state) =
            stale.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION)
        else {
            panic!("the stale-marker record should hydrate");
        };
        assert!(
            state
                .used_bot_workspace_dirs_for_computer(first)
                .contains("scout"),
            "a stale watermark must conservatively reserve the flat names"
        );
        assert!(
            state
                .used_bot_workspace_dirs_for_computer(fresh)
                .contains("scout")
        );
    }

    #[test]
    fn trust_and_hydrate_validates_and_hydrates_in_one_pass() {
        use crate::projection::{ActiveRunEntryRow, ProjectionMutation, SpaceSettingsRow};
        use crate::state::State;

        let base = State::default();
        let settings_row = |updated_seq: i64| {
            let mut row = SpaceSettingsRow::from_state(&base, Seq::ZERO).unwrap();
            row.updated_seq = updated_seq;
            row
        };
        let make_metadata = |hot_projections: HotProjectionRows| ProjectionMetadata {
            last_seq: Seq::from_i64(5).unwrap(),
            floor_seq: Seq::ZERO,
            rebuild_cursor: None,
            projection_seq: Some("5".to_owned()),
            manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
            max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
            hot_projections: Some(hot_projections),
            has_projection_rows: Some(true),
            used_bot_workspace_dirs: Vec::new(),
            used_bot_workspace_dirs_by_computer: BTreeMap::new(),
            used_bot_workspace_dir_owners_by_computer: BTreeMap::new(),
            used_bot_workspace_dirs_complete_seq: None,
            legacy_computer_mcp_rules_repaired_seq: None,
        };
        let valid_hot = |updated_seq: i64| HotProjectionRows {
            space_settings: vec![settings_row(updated_seq)],
            ..HotProjectionRows::default()
        };

        // Valid singleton settings row hydrates directly in a single pass.
        let valid = make_metadata(valid_hot(5));
        assert!(matches!(
            valid.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Trusted(_)
        ));
        assert_eq!(
            valid.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Trusted
        );

        // The marker-side folder list survives a trusted open even when no
        // live Bot owns the folder any more.
        let mut reserved = make_metadata(valid_hot(5));
        reserved.used_bot_workspace_dirs = vec!["Scout".to_owned()];
        match reserved.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION) {
            HydratedProjectionTrust::Trusted(state) => assert!(
                state.used_bot_workspace_dirs.contains("scout"),
                "the marker-side tombstone seeds hydration"
            ),
            _ => panic!("expected a trusted hydration"),
        }

        // Missing space_settings forces Rebuild.
        let missing_settings = make_metadata(HotProjectionRows::default());
        assert!(matches!(
            missing_settings.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("space_settings")
        ));

        // Ahead-of-cursor updated_seq forces Rebuild.
        let ahead = make_metadata(valid_hot(6));
        assert!(matches!(
            ahead.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("updated_seq is ahead of projection_seq")
        ));

        // Orphaned RunReply child forces Rebuild.
        let orphan_run = neha::id::Id::new();
        let orphan_reply = ActiveRunEntryRow {
            run_id: orphan_run.to_string(),
            entry_kind: ActiveRunEntryRow::KIND_REPLY.to_owned(),
            entry_key: "0".to_owned(),
            data_json: serde_json::json!({
                "run": orphan_run,
                "ordinal": 0,
                "reply": {
                    "run": orphan_run,
                    "step": 1,
                    "calls": []
                }
            })
            .to_string(),
        };
        let orphan = make_metadata(HotProjectionRows {
            space_settings: vec![settings_row(5)],
            active_run_entries: vec![orphan_reply],
            ..HotProjectionRows::default()
        });
        assert!(matches!(
            orphan.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("parent active_run")
        ));

        // Corrupt RunAnswer JSON value on a valid parent ActiveRun triggers
        // Rebuild on JSON decode (rather than passing trust() and failing
        // hydration later with StoreError::Corrupt, or failing on missing parent).
        let owner = neha::id::Id::new();
        let computer = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let chat = neha::id::Id::new();
        let message = neha::id::Id::new();
        let active_run_id = neha::id::Id::new();
        let make_event =
            |kind, author, acting: Option<neha::id::Id>, data, at_seq: i64| neha::record::Event {
                seq: Seq::from_i64(at_seq).unwrap(),
                kind,
                version: neha::record::KIND_VERSION,
                at: neha::time::Timestamp::UNIX_EPOCH,
                author,
                acting,
                command: Some(neha::id::Id::new()),
                data,
            };
        let wakeup =
            crate::state::WakeupState::from_state(&base, &crate::state::ColdStore::complete())
                .unwrap();
        let run_plan = crate::commit::CommitPlan::build(
            &base,
            Seq::ZERO,
            vec![
                make_event(
                    neha::record::EventKind::UserJoined,
                    neha::record::Author::User(owner),
                    None,
                    serde_json::json!({"display_name":"Owner","is_admin":true}),
                    1,
                ),
                make_event(
                    neha::record::EventKind::ComputerCreated,
                    neha::record::Author::User(owner),
                    None,
                    serde_json::json!({"computer":computer,"owner":owner,"kind":"local","workspace":"/tmp"}),
                    2,
                ),
                make_event(
                    neha::record::EventKind::BotCreated,
                    neha::record::Author::User(owner),
                    None,
                    serde_json::json!({"bot":bot,"owner":owner,"name":"Bot","computer":computer,"chat":chat}),
                    3,
                ),
                make_event(
                    neha::record::EventKind::ChatCreated,
                    neha::record::Author::User(owner),
                    None,
                    serde_json::json!({"chat":chat,"owner":owner,"bot":bot}),
                    4,
                ),
                make_event(
                    neha::record::EventKind::MessageAdded,
                    neha::record::Author::User(owner),
                    None,
                    serde_json::json!({"message":message,"chat":chat,"text":"work"}),
                    5,
                ),
                make_event(
                    neha::record::EventKind::RunQueued,
                    neha::record::Author::Bot(bot),
                    Some(owner),
                    serde_json::json!({"run":active_run_id,"chat":chat,"bot":bot,"command":active_run_id,"message":message}),
                    6,
                ),
            ],
            &wakeup,
            neha::time::Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let active_run_row = run_plan
            .projection_mutations()
            .iter()
            .find_map(|mutation| match mutation {
                ProjectionMutation::ActiveRunUpsert(row) => Some((**row).clone()),
                _ => None,
            })
            .expect("RunQueued emits an ActiveRun row");

        let matching_run = StoredActiveRunChildrenRow {
            run_id: active_run_id.to_string(),
            status: "queued".to_owned(),
            seq: 5,
            steps_json: "[]".to_owned(),
        };
        let valid_with_run = make_metadata(HotProjectionRows {
            space_settings: vec![settings_row(5)],
            active_run_records: vec![active_run_row.clone()],
            active_runs: vec![matching_run.clone()],
            ..HotProjectionRows::default()
        });
        assert!(matches!(
            valid_with_run.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Trusted(_)
        ));

        // ActiveRun row missing from active runs fails closed.
        let missing_run = make_metadata(HotProjectionRows {
            space_settings: vec![settings_row(5)],
            active_run_records: vec![active_run_row.clone()],
            ..HotProjectionRows::default()
        });
        assert!(matches!(
            missing_run.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("missing from active runs")
        ));

        // Active runs status mismatch against ActiveRun row fails closed.
        let mut wrong_status = matching_run.clone();
        wrong_status.status = "running".to_owned();
        let status_mismatch = make_metadata(HotProjectionRows {
            space_settings: vec![settings_row(5)],
            active_run_records: vec![active_run_row.clone()],
            active_runs: vec![wrong_status],
            ..HotProjectionRows::default()
        });
        assert!(matches!(
            status_mismatch.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("disagrees with active_run")
        ));

        // Extra active runs row without matching ActiveRun row fails closed.
        let extra_run = make_metadata(HotProjectionRows {
            space_settings: vec![settings_row(5)],
            active_runs: vec![matching_run.clone()],
            ..HotProjectionRows::default()
        });
        assert!(matches!(
            extra_run.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("parent active_run")
        ));

        // Corrupt steps_json / mismatched step.run / duplicate action ID fail closed.
        let mut bad_steps = matching_run.clone();
        bad_steps.steps_json = "{not-json".to_owned();
        assert!(matches!(
            make_metadata(HotProjectionRows {
                space_settings: vec![settings_row(5)],
                active_run_records: vec![active_run_row.clone()],
                active_runs: vec![bad_steps],
                ..HotProjectionRows::default()
            })
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("steps_json")
        ));
        let mut wrong_step_run = matching_run.clone();
        wrong_step_run.steps_json =
            serde_json::json!([{"run": neha::id::Id::new(), "index": 1, "tool_calls": 0}])
                .to_string();
        assert!(matches!(
            make_metadata(HotProjectionRows {
                space_settings: vec![settings_row(5)],
                active_run_records: vec![active_run_row.clone()],
                active_runs: vec![wrong_step_run],
                ..HotProjectionRows::default()
            })
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("step run")
        ));
        let dup_action = neha::id::Id::new();
        let dup_action_row = crate::projection::ActionRow {
            action_id: dup_action.to_string(),
            run_id: active_run_id.to_string(),
            step: 1,
            seq: 5,
            tool: "shell".to_owned(),
            arguments_json: "{}".to_owned(),
            server_id: None,
            computer_id: None,
            skill_id: None,
            script: None,
            script_sha256: None,
            finished: 0,
            status: "unknown".to_owned(),
            output: String::new(),
            shell_json: None,
            truncated: 0,
            omitted_bytes: 0,
            error: None,
            image_sha256: None,
            screenshot_generation: None,
        };
        assert!(matches!(
            make_metadata(HotProjectionRows {
                space_settings: vec![settings_row(5)],
                active_run_records: vec![active_run_row.clone()],
                active_runs: vec![matching_run.clone()],
                active_run_actions: vec![dup_action_row.clone(), dup_action_row.clone()],
                ..HotProjectionRows::default()
            })
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("run_actions") && reason.contains("duplicate action id")
        ));
        let mut ahead_action_row = dup_action_row;
        ahead_action_row.seq = 6;
        assert!(matches!(
            make_metadata(HotProjectionRows {
                space_settings: vec![settings_row(5)],
                active_run_records: vec![active_run_row.clone()],
                active_runs: vec![matching_run.clone()],
                active_run_actions: vec![ahead_action_row],
                ..HotProjectionRows::default()
            })
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("run_actions") && reason.contains("ahead of projection_seq")
        ));

        // Corrupt vault_run_grants rows fail closed to Rebuild.
        let invalid_grant = StoredVaultRunGrantRow {
            run_id: "not-a-uuid".to_owned(),
            entry_id: neha::id::Id::new().to_string(),
        };
        assert!(matches!(
            make_metadata(HotProjectionRows {
                space_settings: vec![settings_row(5)],
                vault_run_grants: vec![invalid_grant],
                ..HotProjectionRows::default()
            })
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("vault_requests")
        ));

        let corrupt_answer = ActiveRunEntryRow {
            run_id: active_run_id.to_string(),
            entry_kind: ActiveRunEntryRow::KIND_ANSWER.to_owned(),
            entry_key: ActiveRunEntryRow::answer_key(1, "call-1"),
            data_json: serde_json::json!({
                "run": active_run_id,
                "step": 1,
                "call": "call-1",
                "kind": "vault",
                "value": 12345
            })
            .to_string(),
        };
        let bad_answer = make_metadata(HotProjectionRows {
            space_settings: vec![settings_row(5)],
            active_run_records: vec![active_run_row],
            active_run_entries: vec![corrupt_answer],
            active_runs: vec![matching_run],
            ..HotProjectionRows::default()
        });
        assert!(matches!(
            bad_answer.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("run_answer")
                    && reason.contains("invalid type")
                    && !reason.contains("parent active_run")
        ));
    }

    #[test]
    fn catch_up_and_fail_closed_floor_seq_and_forward_manifest_compat() {
        use crate::projection::SpaceSettingsRow;
        use crate::state::State;

        let one = Seq::from_i64(1).unwrap();
        // Forward-compatible numeric manifests >= 32 are accepted; legacy <= 31 rejected.
        assert!(manifest_version_compatible(Some("32")));
        assert!(manifest_version_compatible(Some("33")));
        assert!(!manifest_version_compatible(Some("31")));
        assert!(!manifest_version_compatible(Some("")));
        assert!(!manifest_version_compatible(Some("broken")));
        assert!(!manifest_version_compatible(None));
        assert!(validate_append_marker(Some("1"), Some("33"), one).is_ok());
        assert!(validate_append_marker(Some("1"), Some("31"), one).is_err());

        let base = State::default();
        let settings_row = |updated_seq: i64| {
            let mut row = SpaceSettingsRow::from_state(&base, Seq::ZERO).unwrap();
            row.updated_seq = updated_seq;
            row
        };

        // Valid lagging projection_seq >= floor_seq enters CatchUp instead of Rebuild.
        let catchup = ProjectionMetadata {
            last_seq: Seq::from_i64(10).unwrap(),
            floor_seq: Seq::from_i64(4).unwrap(),
            rebuild_cursor: None,
            projection_seq: Some("6".to_owned()),
            manifest_version: Some("33".to_owned()),
            max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
            hot_projections: Some(HotProjectionRows {
                space_settings: vec![settings_row(6)],
                ..HotProjectionRows::default()
            }),
            has_projection_rows: Some(true),
            used_bot_workspace_dirs: Vec::new(),
            used_bot_workspace_dirs_by_computer: BTreeMap::new(),
            used_bot_workspace_dir_owners_by_computer: BTreeMap::new(),
            used_bot_workspace_dirs_complete_seq: None,
            legacy_computer_mcp_rules_repaired_seq: None,
        };
        assert!(catchup.needs_cache_validation(MAX_AUTHORITY_KIND_VERSION));
        assert!(catchup.needs_hot_projections(MAX_AUTHORITY_KIND_VERSION));
        assert_eq!(
            catchup.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::CatchUp(Seq::from_i64(6).unwrap())
        );

        // A forward-compatible marker at an exact cursor is trusted without a rebuild.
        let trusted_forward = ProjectionMetadata {
            projection_seq: Some("10".to_owned()),
            manifest_version: Some("33".to_owned()),
            hot_projections: Some(HotProjectionRows {
                space_settings: vec![settings_row(10)],
                ..HotProjectionRows::default()
            }),
            ..catchup.clone()
        };
        assert!(matches!(
            trusted_forward.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Trusted(_)
        ));

        // Any failure once floor_seq > 0 fails closed with Corrupt (never Rebuild).
        let behind_floor = ProjectionMetadata {
            projection_seq: Some("3".to_owned()),
            ..catchup.clone()
        };
        assert!(!behind_floor.needs_cache_validation(MAX_AUTHORITY_KIND_VERSION));
        assert!(matches!(
            behind_floor.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Corrupt(ref reason) if reason.contains("floor_seq=4")
        ));

        let missing_marker_pruned = ProjectionMetadata {
            projection_seq: None,
            ..catchup.clone()
        };
        assert!(matches!(
            missing_marker_pruned.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Corrupt(ref reason) if reason.contains("floor_seq=4")
        ));

        let corrupt_entities_pruned = ProjectionMetadata {
            hot_projections: Some(HotProjectionRows::default()),
            ..catchup.clone()
        };
        assert!(matches!(
            corrupt_entities_pruned.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Corrupt(ref reason) if reason.contains("space_settings")
        ));

        assert!(!manifest_version_compatible(Some("032")));
        assert!(!manifest_version_compatible(Some("+32")));

        // Unfinished rebuild_cursor forces Rebuild when floor_seq == 0 and Corrupt when pruned.
        let unfinished_unpruned = ProjectionMetadata {
            floor_seq: Seq::ZERO,
            rebuild_cursor: Some(Seq::from_i64(5).unwrap()),
            projection_seq: None,
            ..catchup.clone()
        };
        assert!(!unfinished_unpruned.needs_cache_validation(MAX_AUTHORITY_KIND_VERSION));
        assert!(matches!(
            unfinished_unpruned.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Rebuild(ref reason) if reason.contains("did not finish")
        ));

        let unfinished_pruned = ProjectionMetadata {
            rebuild_cursor: Some(Seq::from_i64(5).unwrap()),
            projection_seq: None,
            ..catchup
        };
        assert!(!unfinished_pruned.needs_cache_validation(MAX_AUTHORITY_KIND_VERSION));
        assert!(matches!(
            unfinished_pruned.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Corrupt(ref reason)
                if reason.contains("floor_seq=4") && reason.contains("did not finish")
        ));
    }
}
