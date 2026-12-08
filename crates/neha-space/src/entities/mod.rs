//! The versioned `space_entities` write model.
//!
//! Events remain authoritative. This module only derives cache rows from the
//! already validated touched-state delta and writes them in the append's own
//! transaction.

mod dto;
mod materialize;
#[cfg(feature = "postgres")]
mod postgres;
mod sqlite;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use neha::id::Id;
use neha::seq::Seq;

pub(crate) use dto::EntityPayload;
pub(crate) use dto::{AccessDto, ActionDto, ApprovalCardDto, StepDto};
pub(crate) use dto::{ENTITY_DTO_VERSION, EntityKindName};
pub(crate) use materialize::EntityMaterializer;
#[cfg(all(test, feature = "postgres"))]
pub(crate) use postgres::RUN_CHILDREN_DELETE_SQL;
#[cfg(feature = "postgres")]
pub(crate) use postgres::write_entities as write_postgres_entities;
pub(crate) use sqlite::write_entities as write_sqlite_entities;

use crate::projection::{RunScope, StoredEntityRow};
use crate::state::State;

/// One coalesced cache change. `kind` is always a catalog value, never
/// caller-provided text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EntityMutation {
    pub(crate) kind: EntityKindName,
    pub(crate) entity_id: String,
    pub(crate) dto_version: u16,
    pub(crate) change: EntityChange,
}

/// The final change to one entity row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EntityChange {
    Upsert {
        data_json: String,
        updated_seq: Seq,
    },
    Delete {
        updated_seq: Seq,
    },
    /// Deletes every tuple-key child of a run and its explicitly named actions.
    DeleteRunChildren {
        run: Id,
        action_ids: Vec<Id>,
        updated_seq: Seq,
    },
    /// Deletes every Run a cascade removes and its tuple-key children and
    /// actions, resolved from the projection tables inside the same
    /// transaction instead of from a Hot State Run view.
    DeleteRunScope {
        scope: RunScope,
    },
}

/// The entity kinds keyed by a Run prefix, deleted with every Run.
pub(crate) const RUN_TUPLE_KINDS: [EntityKindName; 6] = [
    EntityKindName::RunStep,
    EntityKindName::RunReply,
    EntityKindName::RunSteer,
    EntityKindName::RunAnswer,
    EntityKindName::ReplySeq,
    EntityKindName::WaitSkip,
];

/// Decodes the cached `page_acl` rows into the Hot authorization index.
///
/// This is deliberately a shadow hydration: callers compare it with replayed
/// State and never replace the event-derived authority with these rows.
fn hydrate_page_acls(rows: &[StoredEntityRow]) -> Result<HashMap<Id, PageAclShadow>, String> {
    let mut page_acls = HashMap::new();
    for row in rows
        .iter()
        .filter(|row| row.kind == EntityKindName::PageAcl.as_str())
    {
        let kind = EntityKindName::parse(&row.kind)
            .ok_or_else(|| format!("unknown page_acl entity kind in {}", row.entity_id))?;
        let version = u16::try_from(row.dto_version)
            .map_err(|_| format!("page_acl {} has an invalid DTO version", row.entity_id))?;
        let payload = EntityPayload::decode(kind, &row.entity_id, version, &row.data_json)
            .map_err(|error| format!("page_acl {} is unreadable: {error}", row.entity_id))?;
        let EntityPayload::PageAcl(dto) = payload else {
            unreachable!("page_acl rows decode to PageAcl payloads");
        };
        page_acls.insert(
            dto.page,
            PageAclShadow {
                owner: dto.owner,
                access: dto.access,
                source_chat: dto.source_chat,
            },
        );
    }
    Ok(page_acls)
}

/// The Page ACL facts the cache records, without the Hot-only Bot and archive
/// flag that a Page record owns.
#[derive(Clone, Debug, PartialEq)]
struct PageAclShadow {
    owner: Id,
    access: neha::record::PageAccess,
    source_chat: Id,
}

/// Fails closed unless cached Page ACLs exactly match replayed Hot State.
pub(crate) fn verify_page_acl_parity(
    rows: &[StoredEntityRow],
    state: &State,
) -> Result<(), String> {
    let cached = hydrate_page_acls(rows)?;
    // The cached row records only owner, access, and source chat. The Page's
    // Bot and read-only flag are derived from the Page record and stay out of
    // the shadow comparison.
    let matching = cached.len() == state.page_acls.len()
        && cached.iter().all(|(page, cached)| {
            state.page_acls.get(page).is_some_and(|acl| {
                acl.owner == cached.owner
                    && acl.access == cached.access
                    && acl.source_chat == cached.source_chat
            })
        });
    if !matching {
        tracing::error!(
            target: "neha::startup",
            event = "projection.page_acl_parity",
            cached = cached.len(),
            replayed = state.page_acls.len(),
            "cached Page ACLs do not match replayed Hot State"
        );
        return Err("cached Page ACLs do not match replayed Hot State".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod page_acl_tests {
    use super::*;
    use crate::entities::dto::PageAclDto;
    use crate::state::PageAcl;
    use neha::record::PageAccess;
    use serde_json::json;

    fn row(page: Id) -> StoredEntityRow {
        let payload = EntityPayload::PageAcl(PageAclDto {
            page,
            owner: Id::new(),
            access: PageAccess::Space,
            source_chat: Id::new(),
        });
        StoredEntityRow {
            kind: EntityKindName::PageAcl.as_str().to_owned(),
            entity_id: page.to_string(),
            dto_version: i64::from(ENTITY_DTO_VERSION),
            data_json: payload.encode(&page.to_string()).unwrap(),
            updated_seq: 1,
        }
    }

    fn hot_acl(shadow: &PageAclShadow) -> PageAcl {
        PageAcl {
            owner: shadow.owner,
            access: shadow.access.clone(),
            source_chat: shadow.source_chat,
            bot: Id::new(),
            read_only: false,
        }
    }

    #[test]
    fn page_acl_hydration_round_trips_and_matches_the_shadow() {
        assert!(EntityKindName::ALL.contains(&EntityKindName::PageAcl));
        let page = Id::new();
        let rows = [row(page)];
        let hydrated = hydrate_page_acls(&rows).unwrap();
        let mut state = State::default();
        state.page_acls = hydrated
            .iter()
            .map(|(page, shadow)| (*page, hot_acl(shadow)))
            .collect();
        verify_page_acl_parity(&rows, &state).unwrap();

        let EntityPayload::PageAcl(dto) = EntityPayload::decode(
            EntityKindName::PageAcl,
            &page.to_string(),
            ENTITY_DTO_VERSION,
            &rows[0].data_json,
        )
        .unwrap() else {
            unreachable!();
        };
        assert_eq!(hydrated[&page].owner, dto.owner);
        assert_eq!(hydrated[&page].access, dto.access);
        assert_eq!(hydrated[&page].source_chat, dto.source_chat);
    }

    #[test]
    fn page_acl_shadow_parity_fails_closed_for_bad_missing_and_stale_rows() {
        let page = Id::new();
        let good = row(page);
        let mut state = State::default();
        state.page_acls = hydrate_page_acls(std::slice::from_ref(&good))
            .unwrap()
            .iter()
            .map(|(page, shadow)| (*page, hot_acl(shadow)))
            .collect();

        assert!(verify_page_acl_parity(&[], &state).is_err());
        assert!(verify_page_acl_parity(std::slice::from_ref(&good), &State::default()).is_err());

        // The Bot and archive flag live only in Hot State; parity stays green
        // when they agree on the fields the cached row records.
        let mut hot_only = state.clone();
        let hot = hot_only.page_acls.get_mut(&page).unwrap();
        hot.bot = Id::new();
        hot.read_only = true;
        verify_page_acl_parity(std::slice::from_ref(&good), &hot_only).unwrap();

        let mut bad_json = good.clone();
        bad_json.data_json = "{".to_owned();
        assert!(hydrate_page_acls(std::slice::from_ref(&bad_json)).is_err());

        let mut bad_version = good.clone();
        bad_version.dto_version = i64::from(ENTITY_DTO_VERSION) + 1;
        assert!(hydrate_page_acls(std::slice::from_ref(&bad_version)).is_err());

        let mut bad_identity = good.clone();
        bad_identity.entity_id = Id::new().to_string();
        assert!(hydrate_page_acls(std::slice::from_ref(&bad_identity)).is_err());

        let mut stale = good;
        stale.data_json = serde_json::to_string(&json!({
            "entity": "page_acl",
            "page": page,
            "owner": Id::new(),
            "access": {"kind": "space"},
            "source_chat": Id::new(),
        }))
        .unwrap();
        assert!(verify_page_acl_parity(&[stale], &state).is_err());
    }
}
