//! Trust markers for the rebuildable entity and projection read models.

use std::collections::BTreeSet;

use neha::record::RunStatus;
use neha::seq::Seq;

use crate::entities::{ENTITY_DTO_VERSION, EntityKindName, EntityPayload};
use crate::schema;

/// The entity/projection writer manifest. Bump this whenever the entity kind
/// catalog, DTO layout, or thirteen-table writer contract changes.
pub(crate) const HOT_STATE_MANIFEST_VERSION: &str = "1";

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
    /// thirteen projection tables.
    pub(crate) fn needs_cache_validation(&self) -> bool {
        self.is_fresh_candidate() || self.marker_failure().is_none()
    }

    pub(crate) fn needs_projection_presence(&self) -> bool {
        self.is_fresh_candidate()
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

/// A planned append may start only at the cursor certified by the marker. A
/// missing marker is acceptable only for a brand-new seq0 Space.
#[cfg_attr(feature = "test-support", allow(dead_code))]
pub(crate) fn validate_append_marker(
    marker: Option<&str>,
    expected_seq: Seq,
) -> Result<(), String> {
    match marker {
        None if expected_seq == Seq::ZERO => Ok(()),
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
        assert!(validate_append_marker(None, Seq::ZERO).is_ok());
        assert!(validate_append_marker(Some("0"), Seq::ZERO).is_ok());
        assert!(validate_append_marker(Some("1"), Seq::from_i64(1).unwrap()).is_ok());
        assert!(validate_append_marker(None, Seq::from_i64(1).unwrap()).is_err());
        assert!(validate_append_marker(Some("0"), Seq::from_i64(1).unwrap()).is_err());
        assert!(validate_append_marker(Some("2"), Seq::from_i64(1).unwrap()).is_err());
        assert!(validate_append_marker(Some("broken"), Seq::from_i64(1).unwrap()).is_err());
    }

    #[test]
    fn bad_markers_rebuild_without_loading_required_cache_rows() {
        for marker in [None, Some("0"), Some("2"), Some("broken")] {
            let metadata = ProjectionMetadata {
                last_seq: Seq::from_i64(1).unwrap(),
                projection_seq: marker.map(str::to_owned),
                manifest_version: Some(HOT_STATE_MANIFEST_VERSION.to_owned()),
                max_authority_kind_version: Some(MAX_AUTHORITY_KIND_VERSION.to_string()),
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
