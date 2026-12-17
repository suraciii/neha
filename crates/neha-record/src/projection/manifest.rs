//! Trust markers for the rebuildable entity and projection read models.

use neha::seq::Seq;

/// The entity/projection writer manifest. Bump this whenever the entity kind
/// catalog, DTO layout, or fifteen-table writer contract changes.
///
/// Version 12 removes the five 1:1 duplicated entity kinds (`task`, `page_acl`,
/// `approval`, `run_step`, `run_action`) from `space_entities` and hydrates
/// `tasks`, `page_acls`, retained `approvals`, and active-run `steps`/`actions`
/// directly from their authoritative projection tables (`proj_tasks`,
/// `proj_pages`, `proj_approvals`, and active `proj_runs`) inside the same
/// repeatable-read cold-open snapshot. Version 11 added `UserApprovalModeDto`
/// on top of version 10 (machine-owner Local Computer consent, Run-scoped
/// Local first-use consent, and denied-call keys), version 9
/// (`GroupDto.canvas`), and version 8 (`ActiveRunDto::last_activity` and
/// `QuestionDto::answer_app_context*`). Upgraded Spaces holding version 11 or
/// earlier rebuild projections once from seq0 before serving.
///
/// Version 13 adds `ApprovalCardDto.review_reason` so an entities-only cold
/// open keeps the Auto review sentence a waiting card carries. Upgraded Spaces
/// holding version 12 or earlier rebuild once so the new rows exist.
///
/// Version 14 adds `ActiveRunDto.addressed_by_steer` so an entities-only cold
/// open keeps the silence a User revoked by addressing the Run, without
/// reading Hot History. Upgraded Spaces holding version 13 or earlier rebuild
/// once so the new field exists.
///
/// Version 15 adds the per-Computer file access a Bot carries, the Computer a
/// lasting rule covers, and the Computer every projected action ran on. An
/// upgraded Space holding version 14 or earlier rebuilds once so the new
/// fields exist.
///
/// Version 16 adds the schema-shaped Vault fields an entry, request, and
/// update hold (template, schema, public values, card defaults, one-off run,
/// and granted entry). An upgraded Space holding version 15 or earlier
/// rebuilds once so the new fields exist.
///
/// Version 17 adds the durable taint flag a finished Run carries, so a cold
/// replay can rebuild a Subagent delivery's taint without the child staying in
/// Hot state. An upgraded Space holding version 16 or earlier rebuilds once so
/// the new field exists.
///
/// Version 18 adds the SSH Computer kind: the connection settings and default
/// remote directory a `ComputerCreated` or `ComputerUpdated` event records,
/// and the settings digests and approved transfer source an approval card
/// keeps, so a resumed action can tell whether the Computer it was answered
/// for is still the one it would reach. An upgraded Space holding version 17
/// or earlier rebuilds once so the new fields exist.
///
/// Version 20 originally added retired per-Computer CLI login presets on top of
/// version 19's standalone Board Grants and Canvas entity. A Space holding an
/// earlier manifest rebuilds once.
///
/// Version 21 adds `VaultRequestDto.ephemeral_only` and the
/// `VaultFieldFormat::OneTimeCode` schema format, so an entities-only cold
/// open preserves one-off secure-form constraints and older writers never read
/// an unknown schema format from a newer snapshot. A Space holding an earlier
/// manifest rebuilds once.
///
/// Version 22 adds `BoardDto.failed` and `BoardDto.deleted_bots` and clears
/// `proj_approvals`, `proj_questions`, and `proj_group_bot_activity` when a
/// standalone Board is deleted, so upgraded Spaces holding version 21 or
/// earlier rebuild once to hydrate Board failure state, deleted-Bot
/// tombstones, and cleaned projection tables.
///
/// Version 23 moves a standalone Board's single Canvas onto `BoardDto.canvas`
/// and removes the retired `board_canvas` multi-document entity kind, so
/// upgraded Spaces holding version 22 or earlier rebuild once to fold any
/// historical Board Canvas documents into the unified single Canvas.
///
/// Version 25 adds the discovery description a Bot, Board, or Group carries,
/// so an entities-only cold open keeps the one-line index peers read before
/// pulling the entity.
///
/// Version 26 adds a Local Computer's owner-chosen execution policy to the
/// Computer entity, so upgraded Spaces holding version 25 or earlier rebuild
/// once and derive the policy their recorded owner consent implies.
///
/// Version 27 adds the Space's chosen review Model to `SpaceSettingsDto`, so
/// an entities-only cold open keeps the Admin's Auto review choice. Upgraded
/// Spaces holding version 26 or earlier rebuild once so the field exists.
///
/// Version 28 adds `ApprovalCardDto.ssh_host_key_fingerprint`, the host key
/// fingerprint an SSH Computer create card pinned, so an entities-only cold
/// open keeps the pin a waiting card recorded.
///
/// Version 29 adds a Hosted Computer's desktop resolution to `ComputerDto`,
/// so an entities-only cold open keeps the recorded tier instead of hydrating
/// the standard one. Upgraded Spaces holding version 28 or earlier rebuild
/// once so the field exists.
///
/// Version 30 adds a Bot's working folder and a Local Computer's default
/// working folder to the Bot and Computer entities, so upgraded Spaces holding
/// version 29 or earlier rebuild once and keep both configured folders.
///
/// Version 31 adds the working-directory source to `ActiveRunDto`, so an
/// upgraded Space holding version 30 or earlier rebuilds once and a resumed Run
/// keeps the folder configuration pinned at its start.
///
/// Version 32 adds `ActiveRunDto.external_taint`, so an entities-only cold open
/// keeps the two-level taint of an active Run; an upgraded Space holding
/// version 31 or earlier rebuilds once and the new field exists.
/// The manifest is a writer contract, not a rollout phase: a Space starts with
/// version 23 as soon as its schema expansion includes every additive
/// projection table. The v38 contract phase is separate and does not gate
/// startup. An N-1 writer that meets version 23 refuses its own append and
/// rebuilds from seq0, so a rolling restart after `--expand` is sufficient.
pub const HOT_STATE_MANIFEST_VERSION: &str = "32";

/// Lowest `hot_state_manifest_version` this build accepts without triggering a
/// seq0 rebuild.
///
/// Starting at manifest 32, additive DTO fields use `#[serde(default)]` and
/// `HOT_STATE_MANIFEST_VERSION` stays frozen at `"32"` until `space_entities`
/// is retired (breaking DTO layout changes use `ENTITY_DTO_VERSION` /
/// `min_reader_version` rather than manifest bumps so rolling N / N-1 writers
/// never downgrade markers or ping-pong rebuilds).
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

/// The greatest authority schema version understood by the v37/1 writer.
pub const MAX_AUTHORITY_KIND_VERSION: i64 = 36;

/// One stored entity row as read from either backend.
#[derive(Clone, Debug)]
pub struct StoredEntityRow {
    pub kind: String,
    pub entity_id: String,
    pub dto_version: i64,
    pub data_json: String,
    pub updated_seq: i64,
}

/// One stored `proj_tasks` row read for Hot `State::tasks` hydration.
#[derive(Clone, Debug)]
pub struct StoredTaskRow {
    pub task_id: String,
    pub group_id: String,
    pub root_message_id: String,
    pub thread_id: String,
    pub owner_id: String,
    pub assignee_id: Option<String>,
    pub state: String,
    pub active_run_id: Option<String>,
    pub claimed_by_id: Option<String>,
    pub created: i64,
    pub changed_seq: i64,
    pub tags_json: String,
    pub needs_json: String,
}

/// One stored `proj_pages` row read for Hot `State::page_acls` hydration.
#[derive(Clone, Debug)]
pub struct StoredPageAclRow {
    pub page_id: String,
    pub owner_id: String,
    pub access: String,
    pub chat_id: String,
    pub bot_id: String,
    pub read_only: i64,
    pub seq: i64,
}

/// One stored `proj_approvals` row read for Hot `State::approvals` hydration.
#[derive(Clone, Debug)]
pub struct StoredApprovalRow {
    pub approval_id: String,
    pub run_id: String,
    pub decided: Option<i64>,
    pub expired: i64,
    pub seq: i64,
    pub card_json: String,
}

/// One active `proj_runs` row read for Hot active-run `steps`, `actions`, and
/// `screenshot_generations` hydration.
#[derive(Clone, Debug)]
pub struct StoredActiveRunChildrenRow {
    pub run_id: String,
    pub status: String,
    pub seq: i64,
    pub steps_json: String,
    pub actions_json: String,
}

/// Authoritative projection rows read inside the same cold-open snapshot as
/// `space_entities` to hydrate the Hot collections without entity duplication.
#[derive(Clone, Debug, Default)]
pub struct HotProjectionRows {
    pub tasks: Vec<StoredTaskRow>,
    pub pages: Vec<StoredPageAclRow>,
    pub approvals: Vec<StoredApprovalRow>,
    pub active_runs: Vec<StoredActiveRunChildrenRow>,
    pub active_run_actions: Vec<crate::projection::ActionRow>,
}

/// A consistent snapshot of the cursor, trust markers, and required DTO rows.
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
    /// Whether this database has the schema 38 additive projection tables.
    pub additive_projections_present: bool,
    pub entities: Option<Vec<StoredEntityRow>>,
    pub hot_projections: Option<HotProjectionRows>,
    pub has_projection_rows: Option<bool>,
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
    /// Trust failed while `floor_seq == 0`; caller may rebuild projections from seq0.
    Rebuild(String),
    /// Trust failed after event pruning (`floor_seq > 0`); seq0 rebuild is forbidden.
    Corrupt(String),
}

/// Result of validating projection trust markers and hydrating Hot [`crate::state::State`]
/// from `space_entities` in a single pass.
pub enum HydratedProjectionTrust {
    /// A brand-new Space has no events and no cache rows to distrust.
    Fresh,
    /// Markers and entity rows are valid at `last_seq`; the hydrated Hot [`crate::state::State`]
    /// is ready for adoption without decoding `space_entities` a second time.
    Trusted(Box<crate::state::State>),
    /// Markers and entity rows are valid at `from_seq` (`floor_seq <= from_seq < last_seq`);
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

    /// Validates trust markers and hydrates Hot [`crate::state::State`] from `space_entities`
    /// in a single JSON-decode pass.
    pub fn trust_and_hydrate(&self, build_schema_version: i64) -> HydratedProjectionTrust {
        if self.floor_seq > self.last_seq {
            return HydratedProjectionTrust::Corrupt(format!(
                "floor_seq {} exceeds last_seq {}",
                self.floor_seq.as_i64(),
                self.last_seq.as_i64()
            ));
        }
        if !self.additive_projections_present {
            // A marker cannot certify a projection table that is not there. A
            // read-only source (the offline migrator) sees that state before
            // any schema repair; it must rebuild rather than trust the cache.
            return self
                .fail_trust("the schema 38 additive projection tables are missing".to_owned());
        }
        if self.rebuild_cursor.is_some() {
            return self.fail_trust("previous projection rebuild did not finish".to_owned());
        }
        let fresh_candidate = self.is_fresh_candidate();
        if fresh_candidate {
            return if self.entities.as_ref().is_some_and(Vec::is_empty)
                && self.has_projection_rows == Some(false)
            {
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
        let Some(entities) = &self.entities else {
            return self.fail_trust("required entity DTO rows were not loaded".to_owned());
        };
        let Some(hot_projections) = &self.hot_projections else {
            return self.fail_trust("required hot projection rows were not loaded".to_owned());
        };
        match crate::entities::hydrate_hot_state_checked(
            entities,
            hot_projections,
            Some(cursor.seq()),
        ) {
            Ok(state) => match cursor {
                MarkerCursor::Exact(_) => HydratedProjectionTrust::Trusted(Box::new(state)),
                MarkerCursor::CatchUp(from_seq) => HydratedProjectionTrust::CatchUp {
                    state: Box::new(state),
                    from_seq,
                },
            },
            Err(reason) => self.fail_trust(reason),
        }
    }

    /// Marker checks are cheap and authoritative. A failed marker sends the
    /// Space straight to rebuild (or fail-closed corruption when pruned) without
    /// decoding every entity or probing all fifteen projection tables.
    pub fn needs_cache_validation(&self, build_schema_version: i64) -> bool {
        self.additive_projections_present
            && self.floor_seq <= self.last_seq
            && self.rebuild_cursor.is_none()
            && (self.is_fresh_candidate() || self.marker_cursor(build_schema_version).is_ok())
    }

    /// Whether the cold-open snapshot must read the four Hot projection tables
    /// (`proj_tasks`, `proj_pages`, `proj_approvals`, active `proj_runs`).
    pub fn needs_hot_projections(&self, build_schema_version: i64) -> bool {
        self.needs_cache_validation(build_schema_version) && !self.is_fresh_candidate()
    }

    pub fn needs_projection_presence(&self) -> bool {
        self.additive_projections_present
            && self.rebuild_cursor.is_none()
            && self.is_fresh_candidate()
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

/// The append gate the previous writer implements: only `projection_seq` must
/// match the cursor. Tests use it to prove that a schema expansion leaves an
/// older writer able to append.
pub fn validate_legacy_append_marker(
    marker: Option<&str>,
    expected_seq: Seq,
) -> Result<(), String> {
    match marker {
        None if expected_seq == Seq::ZERO => Ok(()),
        None => Err("projection_seq is missing".to_owned()),
        Some(marker) => {
            let seq = parse_seq(marker).ok_or_else(|| "projection_seq is corrupt".to_owned())?;
            if seq != expected_seq {
                return Err("projection_seq does not match the cursor".to_owned());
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
                additive_projections_present: true,
                entities: None,
                hot_projections: None,
                has_projection_rows: None,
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
    fn trust_and_hydrate_validates_and_hydrates_in_one_pass() {
        use crate::entities::{ENTITY_DTO_VERSION, EntityChange, EntityMaterializer};
        use crate::state::State;

        let base = State::default();
        let settings = EntityMaterializer::initial_settings(&base).unwrap();
        let EntityChange::Upsert { data_json, .. } = settings.change else {
            panic!("initial_settings must emit an Upsert");
        };
        let settings_row = |updated_seq: i64| StoredEntityRow {
            kind: settings.kind.as_str().to_owned(),
            entity_id: settings.entity_id.clone(),
            dto_version: i64::from(ENTITY_DTO_VERSION),
            data_json: data_json.clone(),
            updated_seq,
        };
        let make_metadata =
            |rows: Vec<StoredEntityRow>, hot_projections: HotProjectionRows| ProjectionMetadata {
                last_seq: Seq::from_i64(5).unwrap(),
                floor_seq: Seq::ZERO,
                rebuild_cursor: None,
                projection_seq: Some("5".to_owned()),
                manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
                max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
                additive_projections_present: true,
                entities: Some(rows),
                hot_projections: Some(hot_projections),
                has_projection_rows: Some(true),
            };

        // Valid singleton settings row hydrates directly in a single pass.
        let valid = make_metadata(vec![settings_row(5)], HotProjectionRows::default());
        assert!(matches!(
            valid.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Trusted(_)
        ));
        assert_eq!(
            valid.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::Trusted
        );

        // Missing space_settings forces Rebuild.
        let missing_settings = make_metadata(Vec::new(), HotProjectionRows::default());
        assert!(matches!(
            missing_settings.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("space_settings")
        ));

        // Ahead-of-cursor updated_seq forces Rebuild.
        let ahead = make_metadata(vec![settings_row(6)], HotProjectionRows::default());
        assert!(matches!(
            ahead.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("updated_seq is ahead of projection_seq")
        ));

        // Retired entity kinds in space_entities fail closed as unknown kinds.
        for retired in ["task", "page_acl", "approval", "run_step", "run_action"] {
            let stale = StoredEntityRow {
                kind: retired.to_owned(),
                entity_id: neha::id::Id::new().to_string(),
                dto_version: i64::from(ENTITY_DTO_VERSION),
                data_json: "{}".to_owned(),
                updated_seq: 5,
            };
            let meta = make_metadata(vec![settings_row(5), stale], HotProjectionRows::default());
            assert!(
                matches!(
                    meta.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
                    HydratedProjectionTrust::Rebuild(ref reason)
                        if reason.contains("unknown entity kind")
                ),
                "retired kind {retired} must trigger rebuild"
            );
        }

        // Orphaned RunReply child forces Rebuild.
        let orphan_run = neha::id::Id::new();
        let orphan_reply = StoredEntityRow {
            kind: "run_reply".to_owned(),
            entity_id: serde_json::json!([orphan_run, 0]).to_string(),
            dto_version: i64::from(ENTITY_DTO_VERSION),
            data_json: serde_json::json!({
                "entity": "run_reply",
                "run": orphan_run,
                "ordinal": 0,
                "reply": {
                    "run": orphan_run,
                    "step": 1,
                    "calls": []
                }
            })
            .to_string(),
            updated_seq: 5,
        };
        let orphan = make_metadata(
            vec![settings_row(5), orphan_reply],
            HotProjectionRows::default(),
        );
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
        let wakeup = crate::state::WakeupState::from_state(&base).unwrap();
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
            .entity_mutations()
            .iter()
            .find_map(|mutation| {
                if mutation.kind == crate::entities::EntityKindName::ActiveRun
                    && let EntityChange::Upsert { data_json, .. } = &mutation.change
                {
                    Some(StoredEntityRow {
                        kind: mutation.kind.as_str().to_owned(),
                        entity_id: mutation.entity_id.clone(),
                        dto_version: i64::from(ENTITY_DTO_VERSION),
                        data_json: data_json.clone(),
                        updated_seq: 5,
                    })
                } else {
                    None
                }
            })
            .expect("RunQueued emits an ActiveRun entity");

        let matching_proj_run = StoredActiveRunChildrenRow {
            run_id: active_run_id.to_string(),
            status: "queued".to_owned(),
            seq: 5,
            steps_json: "[]".to_owned(),
            actions_json: "[]".to_owned(),
        };
        let valid_with_run = make_metadata(
            vec![settings_row(5), active_run_row.clone()],
            HotProjectionRows {
                active_runs: vec![matching_proj_run.clone()],
                ..HotProjectionRows::default()
            },
        );
        assert!(matches!(
            valid_with_run.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Trusted(_)
        ));

        // ActiveRun entity missing from active proj_runs fails closed.
        let missing_proj_run = make_metadata(
            vec![settings_row(5), active_run_row.clone()],
            HotProjectionRows::default(),
        );
        assert!(matches!(
            missing_proj_run.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("missing from active proj_runs")
        ));

        // Active proj_runs status mismatch against ActiveRun entity fails closed.
        let mut wrong_status = matching_proj_run.clone();
        wrong_status.status = "running".to_owned();
        let status_mismatch = make_metadata(
            vec![settings_row(5), active_run_row.clone()],
            HotProjectionRows {
                active_runs: vec![wrong_status],
                ..HotProjectionRows::default()
            },
        );
        assert!(matches!(
            status_mismatch.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("disagrees with active_run")
        ));

        // Extra active proj_runs row without matching ActiveRun entity fails closed.
        let extra_proj_run = make_metadata(
            vec![settings_row(5)],
            HotProjectionRows {
                active_runs: vec![matching_proj_run.clone()],
                ..HotProjectionRows::default()
            },
        );
        assert!(matches!(
            extra_proj_run.trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("parent active_run")
        ));

        // Corrupt steps_json / mismatched step.run / duplicate action ID fail closed.
        let mut bad_steps = matching_proj_run.clone();
        bad_steps.steps_json = "{not-json".to_owned();
        assert!(matches!(
            make_metadata(
                vec![settings_row(5), active_run_row.clone()],
                HotProjectionRows {
                    active_runs: vec![bad_steps],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("steps_json")
        ));
        let mut wrong_step_run = matching_proj_run.clone();
        wrong_step_run.steps_json =
            serde_json::json!([{"run": neha::id::Id::new(), "index": 1, "tool_calls": 0}])
                .to_string();
        assert!(matches!(
            make_metadata(
                vec![settings_row(5), active_run_row.clone()],
                HotProjectionRows {
                    active_runs: vec![wrong_step_run],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("step run")
        ));
        let dup_action = neha::id::Id::new();
        let mut dup_actions = matching_proj_run.clone();
        dup_actions.actions_json = serde_json::json!([
            {"id": dup_action, "run": active_run_id, "step": 1, "tool": "shell"},
            {"id": dup_action, "run": active_run_id, "step": 1, "tool": "shell"}
        ])
        .to_string();
        assert!(matches!(
            make_metadata(
                vec![settings_row(5), active_run_row.clone()],
                HotProjectionRows {
                    active_runs: vec![dup_actions],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason) if reason.contains("duplicate action id")
        ));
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
            make_metadata(
                vec![settings_row(5), active_run_row.clone()],
                HotProjectionRows {
                    active_runs: vec![matching_proj_run.clone()],
                    active_run_actions: vec![dup_action_row.clone(), dup_action_row.clone()],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("proj_run_actions") && reason.contains("duplicate action id")
        ));
        let mut ahead_action_row = dup_action_row;
        ahead_action_row.seq = 6;
        assert!(matches!(
            make_metadata(
                vec![settings_row(5), active_run_row.clone()],
                HotProjectionRows {
                    active_runs: vec![matching_proj_run.clone()],
                    active_run_actions: vec![ahead_action_row],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("proj_run_actions") && reason.contains("ahead of projection_seq")
        ));

        // Ahead-of-cursor proj_tasks, proj_pages, proj_approvals, and column/JSON
        // mismatch on proj_approvals all fail closed to Rebuild.
        let ahead_task = StoredTaskRow {
            task_id: neha::id::Id::new().to_string(),
            group_id: neha::id::Id::new().to_string(),
            root_message_id: neha::id::Id::new().to_string(),
            thread_id: neha::id::Id::new().to_string(),
            owner_id: owner.to_string(),
            assignee_id: None,
            state: "ready".to_owned(),
            active_run_id: None,
            claimed_by_id: None,
            created: 0,
            changed_seq: 6,
            tags_json: "[]".to_owned(),
            needs_json: "[]".to_owned(),
        };
        assert!(matches!(
            make_metadata(
                vec![settings_row(5)],
                HotProjectionRows {
                    tasks: vec![ahead_task],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("proj_tasks") && reason.contains("ahead of projection_seq")
        ));

        let ahead_page = StoredPageAclRow {
            page_id: neha::id::Id::new().to_string(),
            owner_id: owner.to_string(),
            access: serde_json::json!({"kind": "space"}).to_string(),
            chat_id: chat.to_string(),
            bot_id: bot.to_string(),
            read_only: 0,
            seq: 6,
        };
        assert!(matches!(
            make_metadata(
                vec![settings_row(5)],
                HotProjectionRows {
                    pages: vec![ahead_page],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("proj_pages") && reason.contains("ahead of projection_seq")
        ));

        let approval_id = neha::id::Id::new();
        let mismatched_approval = StoredApprovalRow {
            approval_id: approval_id.to_string(),
            run_id: active_run_id.to_string(),
            decided: None,
            expired: 0,
            seq: 5,
            card_json: serde_json::json!({
                "approval": approval_id,
                "run": active_run_id,
                "decided": true,
                "expired": false,
                "seq": "5"
            })
            .to_string(),
        };
        assert!(matches!(
            make_metadata(
                vec![settings_row(5)],
                HotProjectionRows {
                    approvals: vec![mismatched_approval],
                    ..HotProjectionRows::default()
                },
            )
            .trust_and_hydrate(MAX_AUTHORITY_KIND_VERSION),
            HydratedProjectionTrust::Rebuild(ref reason)
                if reason.contains("proj_approvals") && reason.contains("disagrees")
        ));

        let corrupt_answer = StoredEntityRow {
            kind: "run_answer".to_owned(),
            entity_id: serde_json::json!([active_run_id, 1, "call-1"]).to_string(),
            dto_version: i64::from(ENTITY_DTO_VERSION),
            data_json: serde_json::json!({
                "run": active_run_id,
                "step": 1,
                "call": "call-1",
                "kind": "vault",
                "value": 12345
            })
            .to_string(),
            updated_seq: 5,
        };
        let bad_answer = make_metadata(
            vec![settings_row(5), active_run_row, corrupt_answer],
            HotProjectionRows {
                active_runs: vec![matching_proj_run],
                ..HotProjectionRows::default()
            },
        );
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
        use crate::entities::{ENTITY_DTO_VERSION, EntityChange, EntityMaterializer};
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
        let settings = EntityMaterializer::initial_settings(&base).unwrap();
        let EntityChange::Upsert { data_json, .. } = settings.change else {
            panic!("initial_settings must emit an Upsert");
        };
        let settings_row = |updated_seq: i64| StoredEntityRow {
            kind: settings.kind.as_str().to_owned(),
            entity_id: settings.entity_id.clone(),
            dto_version: i64::from(ENTITY_DTO_VERSION),
            data_json: data_json.clone(),
            updated_seq,
        };

        // Valid lagging projection_seq >= floor_seq enters CatchUp instead of Rebuild.
        let catchup = ProjectionMetadata {
            last_seq: Seq::from_i64(10).unwrap(),
            floor_seq: Seq::from_i64(4).unwrap(),
            rebuild_cursor: None,
            projection_seq: Some("6".to_owned()),
            manifest_version: Some("33".to_owned()),
            max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
            additive_projections_present: true,
            entities: Some(vec![settings_row(6)]),
            hot_projections: Some(HotProjectionRows::default()),
            has_projection_rows: Some(true),
        };
        assert!(catchup.needs_cache_validation(MAX_AUTHORITY_KIND_VERSION));
        assert!(catchup.needs_hot_projections(MAX_AUTHORITY_KIND_VERSION));
        assert_eq!(
            catchup.trust(MAX_AUTHORITY_KIND_VERSION),
            ProjectionTrust::CatchUp(Seq::from_i64(6).unwrap())
        );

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
            entities: Some(Vec::new()),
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
