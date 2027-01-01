//! The wire vocabulary of `entity_resolve`.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::entity_ref::EntityRefKind;
use crate::id::Id;

use super::BotPicture;

/// The largest number of entity queries one `entity_resolve` call accepts.
pub const MAX_ENTITY_RESOLVE_ITEMS: usize = 64;

/// Which container an entity lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    /// A one-to-one Chat.
    Chat,
    /// A Group.
    Group,
    /// A standalone Board.
    Board,
}

/// One entity to resolve.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct EntityResolveQuery {
    /// The entity identifier.
    pub id: Id,
    /// The explicit kind; absent probes the candidate kinds in their fixed
    /// priority order for a historical bare UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<EntityRefKind>,
}

/// The parameters of `entity_resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct EntityResolve {
    /// The identifiers to resolve.
    pub items: Vec<EntityResolveQuery>,
}

/// One readable entity, as the caller's authority allows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ResolvedEntity {
    /// The entity identifier.
    pub id: Id,
    /// The entity kind.
    pub kind: EntityRefKind,
    /// The live authoritative title, cleaned and bounded.
    pub title: String,
    /// A short disambiguating line, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subtitle: Option<String>,
    /// The Chat, Group, or Board that holds the entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub container_id: Option<Id>,
    /// The kind of the holding container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub container_kind: Option<ContainerKind>,
    /// The Thread a Task lives in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Task bound to a Thread, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bound_task_id: Option<Id>,
    /// A File's safe media type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub media_type: Option<String>,
    /// A Bot's picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot_picture: Option<BotPicture>,
    /// Whether the entity or its holding Group or Board is archived.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub archived: bool,
    /// Whether this entity can be opened directly. Absent means yes.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    #[ts(as = "Option<bool>", optional)]
    pub navigable: bool,
}

/// The answer of `entity_resolve`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct EntityResolveResult {
    /// The readable entities, in input order; unauthorized, deleted, and
    /// missing identifiers are omitted uniformly.
    pub resolved: Vec<ResolvedEntity>,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(navigable: bool) -> ResolvedEntity {
        ResolvedEntity {
            id: Id::new(),
            kind: EntityRefKind::Page,
            title: "Design doc".to_owned(),
            subtitle: None,
            container_id: None,
            container_kind: None,
            thread_id: None,
            bound_task_id: None,
            media_type: None,
            bot_picture: None,
            archived: false,
            navigable,
        }
    }

    #[test]
    fn navigable_defaults_to_true_and_is_serialized_only_when_false() {
        let explicit_false = serde_json::to_value(entity(false)).unwrap();
        assert_eq!(explicit_false["navigable"], serde_json::json!(false));

        let default_true = serde_json::to_value(entity(true)).unwrap();
        assert!(
            default_true.get("navigable").is_none(),
            "true is the default and stays omitted: {default_true}"
        );

        let omitted: ResolvedEntity = serde_json::from_value(serde_json::json!({
            "id": Id::new(),
            "kind": "page",
            "title": "Design doc",
        }))
        .unwrap();
        assert!(omitted.navigable);
    }
}
