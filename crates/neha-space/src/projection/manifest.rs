//! Trust markers for the rebuildable entity and projection read models.

use std::collections::BTreeSet;

use neha::record::RunStatus;
use neha::seq::Seq;

use crate::entities::{ENTITY_DTO_VERSION, EntityKindName, EntityPayload};
use crate::schema;

/// The entity/projection writer manifest. Bump this whenever the entity kind
/// catalog, DTO layout, or fifteen-table writer contract changes.
///
/// Version 9 adds `GroupDto.canvas` on top of version 8, which adds
/// `ActiveRunDto::last_activity` and `QuestionDto::answer_app_context*` so an
/// entities-only cold open restores active Run staleness clocks and Question
/// answer app contexts identically to full replay. Version 7 removed
/// `EntityKindName::RemovedMcp` (`removed_mcp`) from the entity kind catalog.
/// Upgraded Spaces holding version 8 or earlier rebuild projections once from
/// seq0 so every Group carries its Canvas before serving.
///
/// The manifest is a writer contract, not a rollout phase: a Space starts with
/// version 9 as soon as its schema 38 expansion includes every additive
/// projection table. The v38 contract phase is separate and does not gate
/// startup. An N-1 writer that meets version 9 refuses its own append and
/// rebuilds from seq0, so a rolling restart after `--expand` is sufficient.
pub(crate) const HOT_STATE_MANIFEST_VERSION: &str = "9";

/// The greatest authority schema version understood by the v37/1 writer.
pub(crate) const MAX_AUTHORITY_KIND_VERSION: i64 = 36;

#[cfg(feature = "postgres")]
pub(crate) const MARKER_KEYS: [&str; 3] = [
    "projection_seq",
    "hot_state_manifest_version",
    "max_authority_kind_version",
];

/// One stored entity row as read from either backend.
#[derive(Clone, Debug)]
pub(crate) struct StoredEntityRow {
    pub(crate) kind: String,
    pub(crate) entity_id: String,
    pub(crate) dto_version: i64,
    pub(crate) data_json: String,
    pub(crate) updated_seq: i64,
}

/// A consistent snapshot of the cursor, trust markers, and required DTO rows.
#[derive(Clone, Debug)]
pub(crate) struct ProjectionMetadata {
    pub(crate) last_seq: Seq,
    pub(crate) projection_seq: Option<String>,
    pub(crate) manifest_version: Option<String>,
    pub(crate) max_authority_kind_version: Option<String>,
    /// Whether this database has the schema 38 additive projection tables.
    pub(crate) additive_projections_present: bool,
    pub(crate) entities: Option<Vec<StoredEntityRow>>,
    pub(crate) has_projection_rows: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectionTrust {
    /// A brand-new Space has no events and no cache rows to distrust.
    Fresh,
    Trusted,
    Rebuild(String),
}

impl ProjectionMetadata {
    pub(crate) fn trust(&self) -> ProjectionTrust {
        if !self.additive_projections_present {
            // A marker cannot certify a projection table that is not there. A
            // read-only source (the offline migrator) sees that state before
            // any schema repair; it must rebuild rather than trust the cache.
            return ProjectionTrust::Rebuild(
                "the schema 38 additive projection tables are missing".to_owned(),
            );
        }
        let fresh_candidate = self.last_seq == Seq::ZERO
            && self.projection_seq.is_none()
            && self.manifest_version.is_none()
            && self.max_authority_kind_version.is_none();
        if fresh_candidate {
            return if self.entities.as_ref().is_some_and(Vec::is_empty)
                && self.has_projection_rows == Some(false)
            {
                ProjectionTrust::Fresh
            } else {
                ProjectionTrust::Rebuild(
                    "a seq0 Space has cache rows but no trust marker".to_owned(),
                )
            };
        }
        if let Some(reason) = self.marker_failure() {
            return ProjectionTrust::Rebuild(reason);
        }
        let Some(entities) = &self.entities else {
            return ProjectionTrust::Rebuild("required entity DTO rows were not loaded".to_owned());
        };
        if let Err(reason) = validate_entities(entities, self.last_seq) {
            return ProjectionTrust::Rebuild(reason);
        }
        ProjectionTrust::Trusted
    }

    /// Marker checks are cheap and authoritative. A failed marker sends the
    /// Space straight to rebuild without decoding every entity or probing all
    /// fifteen projection tables.
    pub(crate) fn needs_cache_validation(&self) -> bool {
        self.additive_projections_present
            && (self.is_fresh_candidate() || self.marker_failure().is_none())
    }

    pub(crate) fn needs_projection_presence(&self) -> bool {
        self.additive_projections_present && self.is_fresh_candidate()
    }

    fn is_fresh_candidate(&self) -> bool {
        self.last_seq == Seq::ZERO
            && self.projection_seq.is_none()
            && self.manifest_version.is_none()
            && self.max_authority_kind_version.is_none()
    }

    fn marker_failure(&self) -> Option<String> {
        let Some(marker) = self.projection_seq.as_deref() else {
            return Some("projection_seq is missing".to_owned());
        };
        let Some(projection_seq) = parse_seq(marker) else {
            return Some("projection_seq is not a valid cursor".to_owned());
        };
        if projection_seq != self.last_seq {
            return Some(format!(
                "projection_seq {projection_seq:?} does not match last_seq {:?}",
                self.last_seq
            ));
        }
        if self.manifest_version.as_deref() != Some(HOT_STATE_MANIFEST_VERSION) {
            return Some("hot_state_manifest_version is missing or unsupported".to_owned());
        }
        let Some(authority) = self.max_authority_kind_version.as_deref() else {
            return Some("max_authority_kind_version is missing".to_owned());
        };
        let Ok(authority) = authority.parse::<i64>() else {
            return Some("max_authority_kind_version is not a number".to_owned());
        };
        if authority < 0 || authority > schema::build_schema_version() {
            return Some(
                "max_authority_kind_version is outside this build's supported range".to_owned(),
            );
        }
        None
    }
}

/// A planned append may start only at the cursor and manifest the marker
/// certifies. A missing marker is acceptable only for a brand-new seq0 Space.
///
/// The manifest check is what stops a build that writes the File-scope table
/// from signing its own version over a database whose last writer certified
/// only the older single-row projection. Such a writer must restart and
/// rebuild instead.
#[cfg_attr(feature = "test-support", allow(dead_code))]
pub(crate) fn validate_append_marker(
    marker: Option<&str>,
    manifest: Option<&str>,
    expected_seq: Seq,
) -> Result<(), String> {
    validate_append_marker_at_version(marker, manifest, expected_seq, HOT_STATE_MANIFEST_VERSION)
}

/// The append gate one writer version implements.
///
/// Tests use an older `supported` value to prove the takeover contract: a
/// writer that met manifest 4 refuses its own append and rebuilds instead of
/// signing its older manifest over the cursor log.
fn validate_append_marker_at_version(
    marker: Option<&str>,
    manifest: Option<&str>,
    expected_seq: Seq,
    supported: &str,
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
            if manifest != Some(supported) {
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
#[cfg(test)]
pub(crate) fn validate_legacy_append_marker(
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

fn validate_entities(rows: &[StoredEntityRow], last_seq: Seq) -> Result<(), String> {
    let invalid = |kind: &str, id: &str, reason: String| {
        format!("required entity {kind} {id} is unreadable: {reason}")
    };
    let mut decoded = Vec::with_capacity(rows.len());
    let mut active_runs = BTreeSet::new();
    let mut settings = 0usize;
    for row in rows {
        if row.updated_seq > last_seq.as_i64() {
            return Err(invalid(
                &row.kind,
                &row.entity_id,
                "updated_seq is ahead of projection_seq".to_owned(),
            ));
        }
        let kind = EntityKindName::parse(&row.kind)
            .ok_or_else(|| invalid(&row.kind, &row.entity_id, "unknown entity kind".to_owned()))?;
        let version = u16::try_from(row.dto_version).map_err(|_| {
            invalid(
                &row.kind,
                &row.entity_id,
                "DTO version is out of range".to_owned(),
            )
        })?;
        if version != ENTITY_DTO_VERSION {
            return Err(invalid(
                &row.kind,
                &row.entity_id,
                format!("DTO version {version} is not {ENTITY_DTO_VERSION}"),
            ));
        }
        let payload = EntityPayload::decode(kind, &row.entity_id, version, &row.data_json)
            .map_err(|error| invalid(&row.kind, &row.entity_id, error.to_string()))?;
        match &payload {
            EntityPayload::SpaceSettings(_) => settings += 1,
            EntityPayload::ActiveRun(run) => {
                if !matches!(
                    run.status,
                    RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                ) {
                    return Err(invalid(
                        &row.kind,
                        &row.entity_id,
                        "a terminal run is stored as active".to_owned(),
                    ));
                }
                active_runs.insert(run.id);
            }
            _ => {}
        }
        decoded.push((row, payload));
    }
    if settings != 1 {
        return Err(format!(
            "required space_settings(singleton) row count is {settings}, expected 1"
        ));
    }
    for (row, payload) in decoded {
        let run = match payload {
            EntityPayload::RunStep(dto) => Some(dto.run),
            EntityPayload::RunAction(dto) => Some(dto.run),
            EntityPayload::RunReply(dto) => Some(dto.run),
            EntityPayload::RunSteer(dto) => Some(dto.run),
            EntityPayload::RunAnswer(dto) => Some(dto.run),
            EntityPayload::ReplySeq(dto) => Some(dto.run),
            EntityPayload::WaitSkip(dto) => Some(dto.run),
            _ => None,
        };
        if let Some(run) = run
            && !active_runs.contains(&run)
        {
            return Err(invalid(
                &row.kind,
                &row.entity_id,
                format!("parent active_run {run} is missing"),
            ));
        }
    }
    Ok(())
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
    fn a_manifest_six_writer_refuses_a_manifest_seven_marker() {
        let one = Seq::from_i64(1).unwrap();
        assert!(
            validate_append_marker_at_version(Some("1"), Some("7"), one, "6").is_err(),
            "the N-1 writer must refuse the append and rebuild"
        );
        assert!(validate_append_marker_at_version(Some("1"), Some("6"), one, "6").is_ok());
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
                projection_seq: marker.map(str::to_owned),
                manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
                max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
                additive_projections_present: true,
                entities: None,
                has_projection_rows: None,
            };
            assert!(!metadata.needs_cache_validation(), "{marker:?}");
            assert!(
                matches!(metadata.trust(), ProjectionTrust::Rebuild(_)),
                "{marker:?}"
            );
        }
    }
}
