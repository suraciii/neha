//! `entity_resolve` contracts: all seven kinds, live titles, bare probing,
//! authority omission, strict bounds, and deduplication.

use neha::entity_ref::EntityRefKind;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::role::Role;
use neha::surface::{
    CommandCall, EntityResolve, EntityResolveQuery, EntityResolveResult, ResolvedEntity,
};
use serde_json::json;

use super::super::fixtures::TestSpace;
use super::test_support::primary_bot_fixture;
use crate::commands::execute;
use crate::identity::{Account, Session};

fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

fn account(id: Id, role: Role) -> Account {
    Account {
        id,
        display_name: "Tester".to_owned(),
        is_admin: role.administers(),
        role,
    }
}

async fn query(
    space: &TestSpace,
    who: Id,
    role: Role,
    items: Vec<EntityResolveQuery>,
) -> Result<EntityResolveResult, crate::error::ApiError> {
    let outcome = execute(
        &space.context(),
        &account(who, role),
        &session(),
        Id::new(),
        CommandCall::EntityResolve(EntityResolve { items }),
    )
    .await?;
    Ok(serde_json::from_value(outcome.result).expect("entity_resolve answers its declared type"))
}

struct Fixture {
    owner: Id,
    member: Id,
    outsider: Id,
    bot: Id,
    group: Id,
    board: Id,
    private_group: Id,
    thread_task: Id,
    task: Id,
    thread_preview: Id,
    task_fallback: Id,
    page: Id,
    private_page: Id,
    long_page: Id,
    file: Id,
    private_file: Id,
}

async fn fixture(space: &TestSpace) -> Fixture {
    let owner = Id::new();
    let (_, bot, _chat, _run, member_ids) = primary_bot_fixture(
        space,
        owner,
        "Ada",
        true,
        &[("Grace", false), ("Mallory", false)],
    )
    .await;
    let member = member_ids[0];
    let outsider = member_ids[1];
    let group =
        super::test_support::seed_group(space, owner, "Design Group", &[(member, "read")]).await;
    let board =
        super::test_support::seed_board(space, owner, "Roadmap Board", &[(member, "read")]).await;
    let private_group = super::test_support::seed_group(space, owner, "Private Group", &[]).await;

    let thread_task = Id::new();
    let task = Id::new();
    let thread_preview = Id::new();
    let task_fallback = Id::new();
    let page = Id::new();
    let private_page = Id::new();
    let long_page = Id::new();
    let file = Id::new();
    let private_file = Id::new();
    let long_title = "x".repeat(150);
    let root_owner = Author::User(owner);
    space
        .record(
            Id::new(),
            "entity-resolve-fixture",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    root_owner,
                    json!({"message": thread_task, "chat": group, "text": "Thread preview"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    root_owner,
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": thread_task,
                        "title": "Task title",
                        "owner": owner,
                        "assignee": null,
                        "tags": [],
                        "needs": [],
                        "state": "ready",
                    }),
                )
                .at_version(2),
                EventDraft::new(
                    EventKind::MessageAdded,
                    root_owner,
                    json!({"message": thread_preview, "chat": group, "text": "Fallback thread preview"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    root_owner,
                    json!({
                        "task": task_fallback,
                        "group": group,
                        "root_message": thread_preview,
                        "owner": owner,
                        "assignee": null,
                        "tags": [],
                        "needs": [],
                        "state": "ready",
                    }),
                )
                .at_version(2),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": group,
                        "title": "Design doc",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 12,
                        "sha256": "a".repeat(64),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": private_page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": private_group,
                        "title": "Private doc",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": private_page,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 12,
                        "sha256": "e".repeat(64),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": long_page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": group,
                        "title": long_title,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": long_page,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 12,
                        "sha256": "c".repeat(64),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::FileAdded,
                    root_owner,
                    json!({
                        "file": file,
                        "chat": group,
                        "name": "spec.pdf",
                        "media_type": "application/pdf",
                        "size": 4,
                        "sha256": "b".repeat(64),
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    root_owner,
                    json!({
                        "file": private_file,
                        "chat": private_group,
                        "name": "secret.txt",
                        "media_type": "text/plain",
                        "size": 4,
                        "sha256": "d".repeat(64),
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    Fixture {
        owner,
        member,
        outsider,
        bot,
        group,
        board,
        private_group,
        thread_task,
        task,
        thread_preview,
        task_fallback,
        page,
        private_page,
        long_page,
        file,
        private_file,
    }
}

fn find(result: &EntityResolveResult, id: Id, kind: EntityRefKind) -> &ResolvedEntity {
    result
        .resolved
        .iter()
        .find(|entity| entity.id == id && entity.kind == kind)
        .unwrap_or_else(|| panic!("missing {kind} {id} in {:?}", result.resolved))
}

#[tokio::test]
async fn resolves_the_seven_kinds_with_live_titles_and_metadata() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let items = vec![
        EntityResolveQuery {
            id: f.group,
            kind: Some(EntityRefKind::Group),
        },
        EntityResolveQuery {
            id: f.board,
            kind: Some(EntityRefKind::Board),
        },
        EntityResolveQuery {
            id: f.bot,
            kind: Some(EntityRefKind::Bot),
        },
        EntityResolveQuery {
            id: f.task,
            kind: Some(EntityRefKind::Task),
        },
        EntityResolveQuery {
            id: f.thread_task,
            kind: Some(EntityRefKind::Thread),
        },
        EntityResolveQuery {
            id: f.task_fallback,
            kind: Some(EntityRefKind::Task),
        },
        EntityResolveQuery {
            id: f.thread_preview,
            kind: Some(EntityRefKind::Thread),
        },
        EntityResolveQuery {
            id: f.page,
            kind: Some(EntityRefKind::Page),
        },
        EntityResolveQuery {
            id: f.file,
            kind: Some(EntityRefKind::File),
        },
    ];
    let result = query(&space, f.owner, Role::Owner, items).await.unwrap();
    assert_eq!(result.resolved.len(), 9);

    let group = find(&result, f.group, EntityRefKind::Group);
    assert_eq!(group.title, "Design Group");
    assert_eq!(
        group.container_kind,
        Some(neha::surface::ContainerKind::Group)
    );
    assert!(group.navigable);

    let board = find(&result, f.board, EntityRefKind::Board);
    assert_eq!(board.title, "Roadmap Board");
    assert_eq!(
        board.container_kind,
        Some(neha::surface::ContainerKind::Board)
    );

    let bot = find(&result, f.bot, EntityRefKind::Bot);
    assert_eq!(bot.title, "Scout");

    // D1: the bound Task title wins for a Thread.
    let thread = find(&result, f.thread_task, EntityRefKind::Thread);
    assert_eq!(thread.title, "Task title");
    assert_eq!(thread.bound_task_id, Some(f.task));
    assert_eq!(thread.container_id, Some(f.group));
    assert_eq!(
        thread.container_kind,
        Some(neha::surface::ContainerKind::Group)
    );
    assert_eq!(thread.subtitle.as_deref(), Some("Design Group"));

    let task = find(&result, f.task, EntityRefKind::Task);
    assert_eq!(task.title, "Task title");
    assert_eq!(task.container_id, Some(f.group));
    assert_eq!(task.thread_id, Some(f.thread_task));
    assert_eq!(task.subtitle.as_deref(), Some("Design Group"));

    // Task with no title falls back to its Thread preview, as does a bare Thread.
    let fallback = find(&result, f.task_fallback, EntityRefKind::Task);
    assert_eq!(fallback.title, "Fallback thread preview");
    let preview_thread = find(&result, f.thread_preview, EntityRefKind::Thread);
    assert_eq!(preview_thread.title, "Fallback thread preview");
    assert_eq!(preview_thread.bound_task_id, Some(f.task_fallback));

    let page = find(&result, f.page, EntityRefKind::Page);
    assert_eq!(page.title, "Design doc");
    assert_eq!(page.subtitle.as_deref(), Some("v1"));
    assert_eq!(page.container_id, Some(f.group));

    let file = find(&result, f.file, EntityRefKind::File);
    assert_eq!(file.title, "spec.pdf");
    assert_eq!(file.media_type.as_deref(), Some("application/pdf"));
    assert_eq!(file.container_id, Some(f.group));
}

#[tokio::test]
async fn thread_bound_task_id_is_exposed_only_to_readers() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let unbound = Id::new();
    space
        .record(
            Id::new(),
            "entity-resolve-unbound-thread",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(f.owner),
                json!({"message": unbound, "chat": f.group, "text": "Unbound thread preview"}),
            )],
            json!({}),
        )
        .await;

    let items = vec![
        EntityResolveQuery {
            id: f.thread_task,
            kind: Some(EntityRefKind::Thread),
        },
        EntityResolveQuery {
            id: unbound,
            kind: Some(EntityRefKind::Thread),
        },
    ];
    let member = query(&space, f.member, Role::Member, items.clone())
        .await
        .unwrap();
    let bound = find(&member, f.thread_task, EntityRefKind::Thread);
    assert_eq!(bound.bound_task_id, Some(f.task));
    let unbound_thread = find(&member, unbound, EntityRefKind::Thread);
    assert_eq!(unbound_thread.title, "Unbound thread preview");
    assert_eq!(unbound_thread.bound_task_id, None);

    // Without a read grant on the container, neither the Thread nor its bound
    // Task id appears in the answer.
    let outsider = query(&space, f.outsider, Role::Member, items)
        .await
        .unwrap();
    assert!(outsider.resolved.is_empty(), "{:?}", outsider.resolved);
}

#[tokio::test]
async fn standalone_board_thread_exposes_bound_task_id_only_to_readers() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let board_thread = Id::new();
    let board_task = Id::new();
    let root_owner = Author::User(f.owner);
    space
        .record(
            Id::new(),
            "entity-resolve-board-thread",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    root_owner,
                    json!({"message": board_thread, "chat": f.board, "text": "Board thread preview"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    root_owner,
                    json!({
                        "task": board_task,
                        "group": f.board,
                        "root_message": board_thread,
                        "title": "Board task title",
                        "owner": f.owner,
                        "assignee": null,
                        "tags": [],
                        "needs": [],
                        "state": "ready",
                    }),
                )
                .at_version(2),
            ],
            json!({}),
        )
        .await;

    let items = vec![EntityResolveQuery {
        id: board_thread,
        kind: Some(EntityRefKind::Thread),
    }];
    let member = query(&space, f.member, Role::Member, items.clone())
        .await
        .unwrap();
    let thread = find(&member, board_thread, EntityRefKind::Thread);
    assert_eq!(thread.title, "Board task title");
    assert_eq!(thread.bound_task_id, Some(board_task));
    assert_eq!(thread.container_id, Some(f.board));
    assert_eq!(
        thread.container_kind,
        Some(neha::surface::ContainerKind::Board)
    );
    assert_eq!(thread.subtitle.as_deref(), Some("Roadmap Board"));

    // Without a read grant on the Board, neither the Thread nor its bound Task
    // id appears in the answer.
    let outsider = query(&space, f.outsider, Role::Member, items)
        .await
        .unwrap();
    assert!(outsider.resolved.is_empty(), "{:?}", outsider.resolved);
}

#[tokio::test]
async fn bare_ids_probe_every_kind_and_preserve_input_order() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let ids = [
        f.group,
        f.board,
        f.bot,
        f.task,
        f.thread_task,
        f.page,
        f.file,
    ];
    let result = query(
        &space,
        f.owner,
        Role::Owner,
        ids.into_iter()
            .map(|id| EntityResolveQuery { id, kind: None })
            .collect(),
    )
    .await
    .unwrap();
    let kinds: Vec<(Id, EntityRefKind)> = result
        .resolved
        .iter()
        .map(|entity| (entity.id, entity.kind))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (f.group, EntityRefKind::Group),
            (f.board, EntityRefKind::Board),
            (f.bot, EntityRefKind::Bot),
            (f.task, EntityRefKind::Task),
            (f.thread_task, EntityRefKind::Thread),
            (f.page, EntityRefKind::Page),
            (f.file, EntityRefKind::File),
        ]
    );
}

#[tokio::test]
async fn unauthorized_deleted_and_missing_entities_are_omitted_uniformly() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let missing = Id::new();
    let items = vec![
        EntityResolveQuery {
            id: f.private_group,
            kind: Some(EntityRefKind::Group),
        },
        EntityResolveQuery {
            id: f.private_file,
            kind: Some(EntityRefKind::File),
        },
        EntityResolveQuery {
            id: f.private_page,
            kind: Some(EntityRefKind::Page),
        },
        EntityResolveQuery {
            id: f.bot,
            kind: Some(EntityRefKind::Bot),
        },
        EntityResolveQuery {
            id: missing,
            kind: None,
        },
    ];
    let member = query(&space, f.member, Role::Member, items.clone())
        .await
        .unwrap();
    assert!(member.resolved.is_empty(), "{:?}", member.resolved);

    // The outsider reads neither the Group nor the Board nor its entities.
    let outsider_items = vec![
        EntityResolveQuery {
            id: f.group,
            kind: Some(EntityRefKind::Group),
        },
        EntityResolveQuery {
            id: f.board,
            kind: Some(EntityRefKind::Board),
        },
        EntityResolveQuery {
            id: f.task,
            kind: Some(EntityRefKind::Task),
        },
        EntityResolveQuery {
            id: f.thread_task,
            kind: Some(EntityRefKind::Thread),
        },
        EntityResolveQuery {
            id: f.file,
            kind: Some(EntityRefKind::File),
        },
    ];
    let outsider = query(&space, f.outsider, Role::Member, outsider_items)
        .await
        .unwrap();
    assert!(outsider.resolved.is_empty(), "{:?}", outsider.resolved);

    // The owner still reads everything the member could not.
    let owner = query(&space, f.owner, Role::Owner, items).await.unwrap();
    assert_eq!(owner.resolved.len(), 4);
    assert!(owner.resolved.iter().all(|entity| entity.id != missing));
}

#[tokio::test]
async fn deleted_entities_disappear_and_kind_mismatch_is_not_found() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    space
        .record(
            Id::new(),
            "entity-resolve-delete-page",
            vec![EventDraft::new(
                EventKind::PageDeleted,
                Author::User(f.owner),
                json!({
                    "page": f.page,
                    "access": {"kind": "group"},
                    "source_chat": f.group,
                }),
            )],
            json!({}),
        )
        .await;
    let result = query(
        &space,
        f.owner,
        Role::Owner,
        vec![
            EntityResolveQuery {
                id: f.page,
                kind: Some(EntityRefKind::Page),
            },
            EntityResolveQuery {
                id: f.task,
                kind: Some(EntityRefKind::Thread),
            },
        ],
    )
    .await
    .unwrap();
    assert!(result.resolved.is_empty(), "{:?}", result.resolved);
}

#[tokio::test]
async fn item_bounds_are_strict_and_duplicates_are_answered_once() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let error = query(
        &space,
        f.owner,
        Role::Owner,
        (0..65)
            .map(|_| EntityResolveQuery {
                id: Id::new(),
                kind: None,
            })
            .collect(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    let duplicate = EntityResolveQuery {
        id: f.group,
        kind: None,
    };
    let result = query(
        &space,
        f.owner,
        Role::Owner,
        vec![duplicate.clone(), duplicate],
    )
    .await
    .unwrap();
    assert_eq!(result.resolved.len(), 1);
    assert_eq!(result.resolved[0].kind, EntityRefKind::Group);
}

#[tokio::test]
async fn archived_threads_and_tasks_are_marked_archived() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let before = query(
        &space,
        f.owner,
        Role::Owner,
        vec![
            EntityResolveQuery {
                id: f.task,
                kind: Some(EntityRefKind::Task),
            },
            EntityResolveQuery {
                id: f.thread_task,
                kind: Some(EntityRefKind::Thread),
            },
        ],
    )
    .await
    .unwrap();
    assert!(!find(&before, f.task, EntityRefKind::Task).archived);
    assert!(!find(&before, f.thread_task, EntityRefKind::Thread).archived);

    space
        .record(
            Id::new(),
            "entity-resolve-archive",
            vec![
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::User(f.owner),
                    json!({"task": f.task, "state": "completed", "by": f.owner}),
                ),
                EventDraft::new(
                    EventKind::ThreadArchived,
                    Author::User(f.owner),
                    json!({
                        "chat": f.group,
                        "thread": f.thread_task,
                        "archived": true,
                        "source": "auto",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let after = query(
        &space,
        f.owner,
        Role::Owner,
        vec![
            EntityResolveQuery {
                id: f.task,
                kind: Some(EntityRefKind::Task),
            },
            EntityResolveQuery {
                id: f.thread_task,
                kind: Some(EntityRefKind::Thread),
            },
            EntityResolveQuery {
                id: f.task_fallback,
                kind: Some(EntityRefKind::Task),
            },
            EntityResolveQuery {
                id: f.thread_preview,
                kind: Some(EntityRefKind::Thread),
            },
        ],
    )
    .await
    .unwrap();
    assert!(find(&after, f.task, EntityRefKind::Task).archived);
    assert!(find(&after, f.thread_task, EntityRefKind::Thread).archived);
    assert!(!find(&after, f.task_fallback, EntityRefKind::Task).archived);
    assert!(!find(&after, f.thread_preview, EntityRefKind::Thread).archived);

    // An archived container still marks its entities archived.
    let other = TestSpace::open().await;
    let g = fixture(&other).await;
    other
        .record(
            Id::new(),
            "entity-resolve-container-archive",
            vec![EventDraft::new(
                EventKind::GroupArchived,
                Author::User(g.owner),
                json!({"group": g.group, "archived": true}),
            )],
            json!({}),
        )
        .await;
    let container = query(
        &other,
        g.owner,
        Role::Owner,
        vec![
            EntityResolveQuery {
                id: g.group,
                kind: Some(EntityRefKind::Group),
            },
            EntityResolveQuery {
                id: g.task,
                kind: Some(EntityRefKind::Task),
            },
            EntityResolveQuery {
                id: g.thread_task,
                kind: Some(EntityRefKind::Thread),
            },
        ],
    )
    .await
    .unwrap();
    assert!(find(&container, g.group, EntityRefKind::Group).archived);
    assert!(find(&container, g.task, EntityRefKind::Task).archived);
    assert!(find(&container, g.thread_task, EntityRefKind::Thread).archived);
}

#[tokio::test]
async fn titles_are_trimmed_and_truncated_to_120_chars() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let result = query(
        &space,
        f.owner,
        Role::Owner,
        vec![EntityResolveQuery {
            id: f.long_page,
            kind: Some(EntityRefKind::Page),
        }],
    )
    .await
    .unwrap();
    assert_eq!(result.resolved.len(), 1);
    assert_eq!(result.resolved[0].title.chars().count(), 120);
}

#[test]
fn wire_args_reject_unknown_fields_and_non_entity_targets_stay_out() {
    let err = serde_json::from_value::<CommandCall>(json!({
        "name": "entity_resolve",
        "args": {"items": [], "extra": true}
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"), "{err}");

    let err = serde_json::from_value::<EntityResolve>(json!({
        "items": [{"id": Id::new(), "kind": "thread", "extra": 1}]
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"), "{err}");

    assert!(neha::entity_ref::parse_entity_uri(&format!("neha://thread/{}", Id::new())).is_none());
}

#[tokio::test]
async fn identifiers_from_another_space_never_resolve() {
    let space = TestSpace::open().await;
    let other = TestSpace::open().await;
    let local = fixture(&space).await;
    let foreign = fixture(&other).await;
    let result = query(
        &space,
        local.owner,
        Role::Owner,
        vec![
            EntityResolveQuery {
                id: foreign.group,
                kind: Some(EntityRefKind::Group),
            },
            EntityResolveQuery {
                id: foreign.task,
                kind: Some(EntityRefKind::Task),
            },
            EntityResolveQuery {
                id: foreign.page,
                kind: Some(EntityRefKind::Page),
            },
            EntityResolveQuery {
                id: foreign.file,
                kind: Some(EntityRefKind::File),
            },
            EntityResolveQuery {
                id: foreign.bot,
                kind: Some(EntityRefKind::Bot),
            },
            EntityResolveQuery {
                id: foreign.board,
                kind: Some(EntityRefKind::Board),
            },
        ],
    )
    .await
    .unwrap();
    assert!(result.resolved.is_empty(), "{:?}", result.resolved);
}

#[tokio::test]
async fn widget_backing_files_do_not_resolve_as_files() {
    let space = TestSpace::open().await;
    let f = fixture(&space).await;
    let widget_file = Id::new();
    space
        .record(
            Id::new(),
            "entity-resolve-widget-file",
            vec![EventDraft::new(
                EventKind::FileAdded,
                Author::User(f.owner),
                json!({
                    "file": widget_file,
                    "chat": f.group,
                    "name": "widget.html",
                    "media_type": neha::record::WIDGET_MIME_TYPE,
                    "size": 16,
                    "sha256": "f".repeat(64),
                }),
            )],
            json!({}),
        )
        .await;

    let result = query(
        &space,
        f.owner,
        Role::Owner,
        vec![
            EntityResolveQuery {
                id: widget_file,
                kind: Some(EntityRefKind::File),
            },
            EntityResolveQuery {
                id: widget_file,
                kind: None,
            },
        ],
    )
    .await
    .unwrap();
    assert!(result.resolved.is_empty(), "{:?}", result.resolved);
}
