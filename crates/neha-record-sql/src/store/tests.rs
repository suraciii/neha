use std::path::{Path, PathBuf};
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, PageAccess};
use neha::seq::Seq;
use neha::time::Timestamp;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection as _, SqliteConnection, SqlitePool};

use super::{
    AppendRequest, ContinuationWrite, Projection, RoutingIds, Store, StoreError, VaultValueWrite,
};
use crate::schema::SCHEMA_VERSION;

async fn open() -> (tempfile::TempDir, PathBuf, Store) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("space.db");
    let store = Store::open_fast_for_test(&db).await.unwrap();

    (dir, db, store)
}

/// Rebuilds every canonical projection table from the retained record through
/// the explicit offline helper, replacing the retired runtime rebuild.
async fn rebuild_offline(store: &Store) {
    let path = store
        .database_file()
        .expect("SQLite record path")
        .to_path_buf();
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .busy_timeout(std::time::Duration::from_secs(5));
    let mut connection = <SqliteConnection as sqlx::Connection>::connect_with(&options)
        .await
        .unwrap();
    let mut tx = sqlx::Connection::begin(&mut connection).await.unwrap();
    crate::store::projection_metadata::rebuild_projections_in_tx(&mut crate::db::DbExec::Sqlite(
        &mut tx,
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn draft(kind: EventKind) -> EventDraft {
    let user = Id::new();
    match kind {
        EventKind::UserJoined => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventKind::UserRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "owner": Id::new()}),
        ),
        EventKind::UserUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "role": "admin"}),
        ),
        EventKind::UserWebSearchSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "web_search": {}}),
        ),
        EventKind::UserTransferred => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"to": Id::new()}),
        ),
        EventKind::InvitationChanged => {
            EventDraft::new(kind, Author::User(user), serde_json::json!({}))
        }
        EventKind::SubagentAnswered => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"run": Id::new(), "step": 1, "call": "call", "answer": "answer"}),
        )
        .acting(Id::new()),
        EventKind::SpaceUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"welcome_bot": false}),
        ),
        EventKind::SpaceQuotasUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"hosted_computers_per_user": 1, "hosted_computers_per_space": 2}),
        ),
        EventKind::SpaceLimitsUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"max_concurrent_runs_per_bot": 4}),
        ),
        EventKind::SpaceReviewModel => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"model": Id::new()}),
        ),
        EventKind::ProviderUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"provider": Id::new(), "enabled": false}),
        ),
        EventKind::ProviderAdded => {
            let provider = Id::new();
            let model = Id::new();
            EventDraft::new(
                kind,
                Author::User(user),
                serde_json::json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:9/v1",
                    "models": [{
                        "id": model,
                        "name": "model",
                        "context_limit": 1000,
                        "max_output": 100,
                        "reads_images": false,
                    }],
                    "default_model": model,
                }),
            )
        }
        EventKind::ProviderModelsUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "provider": Id::new(),
                "models": [],
                "default_model": null,
            }),
        ),
        EventKind::ProviderKeyReplaced => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"provider": Id::new()}),
        ),
        EventKind::ProviderRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"provider": Id::new()}),
        ),
        EventKind::RunContext => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"run": Id::new(), "working_dir": "/tmp"}),
        )
        .acting(Id::new()),
        EventKind::BotUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "full_access": true}),
        ),
        EventKind::BotRenamed => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "name": "Scout"}),
        ),
        EventKind::BotAccessChanged => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "access": {"kind": "everyone"}}),
        ),
        EventKind::BotMoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "bot": Id::new(),
                "from": Id::new(),
                "to": Id::new(),
            }),
        ),
        EventKind::BotCreated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "bot": Id::new(),
                "owner": user,
                "name": "Scout",
                "computer": Id::new(),
                "chat": Id::new(),
            }),
        ),
        EventKind::ComputerCreated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "computer": Id::new(),
                "owner": user,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
        ),
        EventKind::ComputerUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "computer": Id::new(),
                "sharing": "shared",
            }),
        ),
        EventKind::ComputerRenamed => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new(), "name": "Desktop"}),
        ),
        EventKind::ComputerDeleted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new()}),
        ),
        EventKind::ComputerGrantAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new(), "bot": Id::new()}),
        ),
        EventKind::ComputerGrantRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new(), "bot": Id::new()}),
        ),
        EventKind::LocalExecutionPolicySet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new(), "policy": "allow"}),
        ),
        EventKind::ComputerAppGrantSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "computer": Id::new(),
                "app_id": "com.example.notes",
                "app_name": "Notes",
                "allow_foreground": true,
            }),
        ),
        EventKind::ComputerAppGrantRevoked => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new(), "app_id": "com.example.notes"}),
        ),
        EventKind::ComputerAppForegroundPolicySet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"computer": Id::new(), "require_foreground_consent": false}),
        ),
        EventKind::ChatCreated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"chat": Id::new(), "owner": user, "bot": Id::new()}),
        ),
        EventKind::GroupCreated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"group": Id::new(), "owner": user, "name": "Group"}),
        ),
        EventKind::GroupUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"group": Id::new(), "description": "Research"}),
        ),
        EventKind::GroupMemberAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "group": Id::new(),
                "member": {"kind": "user", "id": Id::new()},
                "added_by": user,
            }),
        ),
        EventKind::GroupMemberRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "group": Id::new(),
                "member": {"kind": "user", "id": Id::new()},
                "removed_by": user,
            }),
        ),
        EventKind::GroupStateChanged => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"group": Id::new()}),
        ),
        EventKind::GroupGrantSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "group": Id::new(),
                "principal": {"kind": "user", "id": Id::new()},
                "role": "post",
            }),
        ),
        EventKind::GroupGrantRevoked => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "group": Id::new(),
                "principal": {"kind": "user", "id": Id::new()},
            }),
        ),
        EventKind::GroupBotSubscriptionSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "group": Id::new(),
                "bot": Id::new(),
                "subscription": "mentions",
            }),
        ),
        EventKind::GroupArchived => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "group": Id::new(),
                "archived": true,
            }),
        ),
        EventKind::ThreadArchived => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "chat": Id::new(),
                "thread": Id::new(),
                "archived": true,
                "source": "manual",
            }),
        ),
        EventKind::AutomationAdded => {
            let bot = Id::new();
            EventDraft::new(
                kind,
                Author::Bot(bot),
                serde_json::json!({
                    "work": Id::new(),
                    "bot": bot,
                    "conversation": Id::new(),
                    "creator": user,
                    "name": "daily",
                    "trigger": {"kind": "schedule", "every_seconds": 300},
                    "prompt": "do it",
                    "time_zone": "UTC"
                }),
            )
            .acting(user)
        }
        EventKind::AutomationUpdated => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"work": Id::new(), "paused": true}),
        )
        .acting(user),
        EventKind::AutomationRemoved => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"work": Id::new()}),
        )
        .acting(user),
        EventKind::AutomationFired => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "work": Id::new(),
                "scheduled_at": "2025-01-01T00:00:00Z",
                "outcome": {"kind": "skipped", "reason": "paused"}
            }),
        )
        .acting(user),
        EventKind::AutomationFingerprint => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"work": Id::new(), "fingerprint": "0".repeat(64)}),
        )
        .acting(user),
        EventKind::AutomationAutoPaused => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"work": Id::new(), "failures": 5}),
        )
        .acting(user),
        EventKind::AutomationStopped => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "work": Id::new(),
                "bot": Id::new(),
                "creator": user,
                "conversation": Id::new(),
            }),
        )
        .acting(user),
        EventKind::NotificationMuted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "user": user,
                "scope": {"kind": "space"},
                "muted": true,
            }),
        ),
        EventKind::UserInFlightMode => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "in_flight_mode": "steer"}),
        ),
        EventKind::UserApprovalMode => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "approval_mode": "standard"}),
        ),
        EventKind::GroupBoardSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"group": Id::new(), "board": null}),
        ),
        EventKind::GroupCanvasSaved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"group": Id::new(), "revision": 1, "content": "notes"}),
        ),
        EventKind::TaskCreated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "task": Id::new(),
                "group": Id::new(),
                "root_message": Id::new(),
                "owner": user,
                "tags": [],
                "needs": [],
                "state": "ready",
            }),
        ),
        EventKind::TaskUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"task": Id::new(), "tags": []}),
        ),
        EventKind::TaskStateChanged => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "task": Id::new(),
                "state": "canceled",
                "by": user,
            }),
        ),
        EventKind::BoardCreated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "board": Id::new(),
                "owner": user,
                "name": "Board",
                "claimants": [],
                "tags": [],
            }),
        ),
        EventKind::BoardUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"board": Id::new(), "name": "Board"}),
        ),
        EventKind::BoardGrantSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"board": Id::new(), "principal": {"kind": "everyone"}, "role": "read"}),
        ),
        EventKind::BoardGrantRevoked => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"board": Id::new(), "principal": {"kind": "everyone"}}),
        ),
        EventKind::BoardArchived => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"board": Id::new(), "archived": true}),
        ),
        EventKind::BoardCanvasSaved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"board": Id::new(), "revision": 1, "content": "Notes"}),
        ),
        EventKind::BoardDeleted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"board": Id::new()}),
        ),
        EventKind::UserPrimaryBotSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "bot": Id::new()}),
        ),
        EventKind::GroupDeleted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"group": Id::new(), "deleted_by": user, "members": [user]}),
        ),
        EventKind::BotDeleted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "deleted_by": user, "groups": []}),
        ),
        EventKind::MessageAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "message": Id::new(),
                "chat": Id::new(),
                "text": "hello",
                "run": null,
            }),
        ),
        EventKind::FileAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "file": Id::new(),
                "chat": Id::new(),
                "name": "report.csv",
                "media_type": "text/csv",
                "size": 7,
                "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            }),
        ),
        EventKind::FileDeleted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"file": Id::new(), "chat": Id::new()}),
        ),
        EventKind::PageCreated => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "page": Id::new(),
                "owner": user,
                "bot": Id::new(),
                "source_chat": Id::new(),
                "title": "Report",
            }),
        )
        .acting(user),
        EventKind::PageSaved => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "page": Id::new(),
                "version": 1,
                "media_type": "text/html",
                "size": 5,
                "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            }),
        )
        .acting(user),
        EventKind::PageRenamed => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"page": Id::new(), "title": "Report"}),
        ),
        EventKind::PageAccessChanged => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "page": Id::new(),
                "previous": {"kind": "owner_only"},
                "access": {"kind": "space"},
            }),
        ),
        EventKind::PageDeleted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"page": Id::new(), "access": {"kind": "owner_only"}}),
        ),
        EventKind::PageTransferred => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "page": Id::new(),
                "from": user,
                "to": Id::new(),
                "access": {"kind": "space"},
            }),
        ),
        EventKind::PageArchived => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "page": Id::new(),
                "bot": Id::new(),
                "archived_by": user,
            }),
        ),
        EventKind::PagePublicLinkEnabled | EventKind::PagePublicLinkRevoked => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"page": Id::new(), "token_hash": "ab".repeat(32)}),
        ),
        EventKind::BotTemplateLinkPublished => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "token_hash": "ab".repeat(32)}),
        ),
        EventKind::BotTemplateLinkRevoked => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new()}),
        ),
        EventKind::RunQueued => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(user),
        EventKind::RunStarted => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(user),
        EventKind::RunAccess => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "full_access": false,
                "grants": ["/data/shared"],
            }),
        )
        .acting(user),
        EventKind::RunFinished => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "status": "succeeded",
                "reply": null,
                "usage": null,
                "error": null,
            }),
        )
        .acting(user),
        EventKind::RunStep => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "tool_calls": 0,
            }),
        )
        .acting(user),
        EventKind::ActionStarted => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "action": Id::new(),
                "tool": "shell",
                "arguments": {"command": "true"},
            }),
        )
        .acting(user),
        EventKind::ActionFinished => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "action": Id::new(),
                "tool": "shell",
                "status": "succeeded",
                "output": "ok",
            }),
        )
        .acting(user),
        EventKind::RunReply => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "content": null,
                "calls": [{"call": "call-1-0", "tool": "shell", "arguments": {"command": "true"}}],
                "usage": null,
            }),
        )
        .acting(user),
        EventKind::RunSteered => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"run": Id::new(), "message": Id::new()}),
        ),
        EventKind::ApprovalRequested => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "approval": Id::new(),
                "run": Id::new(),
                "bot": Id::new(),
                "computer": Id::new(),
                "chat": Id::new(),
                "acting": user,
                "action": Id::new(),
                "index": 0,
                "step": 1,
                "call": "call-1-0",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "shell: true",
                "reason": "first_use_local",
                "lasting_scope": null,
                "cautions": ["not_undoable"],
            }),
        )
        .acting(user),
        EventKind::ApprovalDecided => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "approval": Id::new(),
                "run": Id::new(),
                "allow": true,
                "lasting": false,
                "user": user,
            }),
        )
        .acting(user),
        EventKind::ApprovalExpired => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"approval": Id::new(), "run": Id::new()}),
        )
        .acting(user),
        EventKind::RuleAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "rule": Id::new(),
                "bot": Id::new(),
                "user": user,
                "effect": "ask",
                "tool": "shell",
            }),
        )
        .acting(user),
        EventKind::RuleRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"rule": Id::new(), "bot": Id::new(), "user": user}),
        )
        .acting(user),
        EventKind::ApprovalExceptionAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "user": user,
                "id": "rule-1",
                "effect": "ask",
                "text": "Confirm transfers",
                "enabled": true,
                "created_at": 1,
            }),
        ),
        EventKind::ApprovalExceptionRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "id": "rule-1"}),
        ),
        EventKind::ApprovalExceptionToggled => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"user": user, "id": "rule-1", "enabled": false}),
        ),
        EventKind::SkillAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "skill": Id::new(),
                "library": "space",
                "name": "weekly-report",
                "description": "Write the weekly report.",
                "body": "1. Collect.",
                "scripts": [],
            }),
        ),
        EventKind::SkillUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "skill": Id::new(),
                "library": "space",
                "name": "weekly-report",
                "description": "Write the weekly report.",
                "body": "1. Collect.",
                "scripts": [],
                "references": [],
                "assets": [],
            }),
        ),
        EventKind::SkillRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"skill": Id::new()}),
        ),
        EventKind::BotSkillEnabled | EventKind::BotSkillDisabled => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "skill": Id::new()}),
        ),
        EventKind::McpServerAdded => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "server": Id::new(),
                "name": "docs",
                "url": "https://example.com/mcp",
                "scope": "space",
                "by": user,
            }),
        ),
        EventKind::McpServerAuthRequired => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"server": Id::new(), "auth_required": true, "scope": "space"}),
        ),
        EventKind::McpServerUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "server": Id::new(),
                "url": null,
                "credential": true,
                "by": user,
            }),
        ),
        EventKind::McpServerRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"server": Id::new()}),
        ),
        EventKind::McpOAuthClientSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "server": Id::new(),
                "client_id": "client",
                "has_secret": false,
                "auth_method": "none",
                "by": user,
                "scope": "space",
            }),
        ),
        EventKind::McpOAuthClientCleared => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"server": Id::new(), "by": user, "scope": "space"}),
        ),
        EventKind::BotMcpEnabled | EventKind::BotMcpDisabled => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"bot": Id::new(), "server": Id::new()}),
        ),
        EventKind::PluginInstalled => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "plugin": Id::new(),
                "name": "reports",
                "digest": "a".repeat(64),
                "source": "https://example.com/acme/reports@abc1234",
                "servers": [],
                "skills": [],
            }),
        ),
        EventKind::PluginUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "plugin": Id::new(),
                "name": "reports",
                "digest": "b".repeat(64),
                "source": "https://example.com/acme/reports@def5678",
                "servers": [],
                "skills": [],
            }),
        ),
        EventKind::PluginReported => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "plugin": Id::new(),
                "skipped": ["skills/x: the skill `x` is skipped"],
            }),
        ),
        EventKind::PluginRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"plugin": Id::new()}),
        ),
        EventKind::PluginEnabled | EventKind::PluginDisabled => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"plugin": Id::new()}),
        ),
        EventKind::MemoryAdded => {
            let bot = Id::new();
            EventDraft::new(
                kind,
                Author::Bot(bot),
                serde_json::json!({
                    "memory": Id::new(),
                    "bot": bot,
                    "kind": "note",
                    "scope": "owner",
                    "author": bot,
                    "author_bot": true,
                    "acting": user,
                    "source": Id::new(),
                    "source_kind": "run",
                    "text": "note",
                    "replaces": [],
                }),
            )
            .acting(user)
        }
        EventKind::MemoryRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"memory": Id::new()}),
        )
        .acting(user),
        EventKind::MemoryAnswered => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "call": "call-1",
                "answer": "{}",
            }),
        )
        .acting(user),
        EventKind::ChatCompacted => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "chat": Id::new(),
                "bot": Id::new(),
                "up_to_seq": 1,
                "summary": "earlier messages",
            }),
        )
        .acting(user),
        EventKind::RunPlanned => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "call": "call-1",
                "entries": [{"title": "a line", "state": "done"}],
            }),
        )
        .acting(user),
        EventKind::PlanUpdated => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "chat": Id::new(),
                "run": Id::new(),
                "step": 1,
                "call": "call-1",
                "entries": [{"title": "a line", "state": "done", "note": "done it"}],
            }),
        )
        .acting(user),
        EventKind::VaultRequested => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "request": Id::new(),
                "run": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "acting": user,
                "step": 1,
                "index": 0,
                "call": "call-1",
                "kind": "secret",
                "name": "site-api-key",
                "label": "Site API key",
                "purpose": "Use it to call the site.",
            }),
        )
        .acting(user),
        EventKind::VaultSaved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "entry": Id::new(),
                "owner": user,
                "kind": "secret",
                "name": "site-api-key",
                "label": "Site API key",
                "hint": "Use it to call the site.",
                "bots": "all",
            }),
        )
        .acting(user),
        EventKind::VaultAnswered => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "call": "call-1",
                "answer": "Saved the Vault entry",
            }),
        )
        .acting(user),
        EventKind::VaultDeclined => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"request": Id::new(), "run": Id::new(), "user": user}),
        )
        .acting(user),
        EventKind::CredentialExpired => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"request": Id::new(), "run": Id::new()}),
        )
        .acting(user),
        EventKind::QuestionRequested => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "question": Id::new(),
                "message": Id::new(),
                "run": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "acting": user,
                "step": 1,
                "index": 0,
                "call": "call-1-0",
                "input": {"text": "Continue?"},
            }),
        )
        .acting(user),
        EventKind::QuestionDecided => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "question": Id::new(),
                "run": Id::new(),
                "user": user,
                "decision": {"kind": "skipped"},
            }),
        )
        .acting(user),
        EventKind::QuestionExpired => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"question": Id::new(), "run": Id::new()}),
        )
        .acting(user),
        EventKind::VaultRemoved => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"entry": Id::new()}),
        ),
        EventKind::VaultUsed => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"entry": Id::new(), "bot": Id::new(), "computer": Id::new()}),
        )
        .acting(user),
        EventKind::VaultUpdated => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "entry": Id::new(),
                "owner": user,
                "label": "Site API key",
                "hint": "Use it to call the site.",
                "bots": "all",
                "value_replaced": false,
            }),
        ),
        EventKind::VaultRequestGranted => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "request": Id::new(),
                "run": Id::new(),
                "entry": Id::new(),
                "bot": Id::new(),
                "persistent": false,
            }),
        )
        .acting(user),
        EventKind::ScreenControl => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "session": "session-1",
                "bot": Id::new(),
                "controller": user,
                "action": "claimed",
            }),
        ),
        EventKind::RunWaiting => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"run": Id::new(), "reason": "control"}),
        )
        .acting(user),
        EventKind::RunResumed => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "run": Id::new(),
                "reason": "control",
                "instruction": "look again",
            }),
        )
        .acting(user),
        EventKind::LabsFlagSet => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "scope": "user",
                "user": user,
                "key": "test_user_lab",
                "enabled": true,
            }),
        ),
        EventKind::SummonAdded => EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({
                "summon": Id::new(),
                "message": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "run": Id::new(),
                "acting": user,
                "kind": "decision",
                "reason": "Pick one",
            }),
        )
        .acting(user),
        EventKind::SummonDismissed => EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({
                "summon": Id::new(),
                "user": user,
                "chat": Id::new(),
            }),
        ),
    }
}

fn request(events: Vec<EventDraft>) -> AppendRequest {
    AppendRequest::new(Id::new(), "fingerprint", events)
}

#[tokio::test]
async fn vault_values_commit_and_delete_with_their_events() {
    let (_dir, _home, store) = open().await;
    let entry = Id::new();
    let owner = Id::new();
    let sealed = Id::new();
    let command = Id::new();
    let appended = store
        .append(
            AppendRequest::new(command, "save", vec![draft(EventKind::UserJoined)])
                .with_vault_writes(vec![VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext: vec![1, 2, 3],
                }]),
        )
        .await
        .unwrap();
    assert!(!appended.existing);
    let rows = store.vault_values_for(&[entry]).await.unwrap();
    let row = rows.get(&entry).expect("the saved row");
    assert_eq!(row.owner, owner);
    assert_eq!(row.sealed, sealed);
    assert_eq!(row.ciphertext, vec![1, 2, 3]);

    store
        .append(
            AppendRequest::new(Id::new(), "remove", vec![draft(EventKind::VaultRemoved)])
                .with_vault_writes(vec![VaultValueWrite::Delete { entry }]),
        )
        .await
        .unwrap();
    assert!(store.vault_values_for(&[entry]).await.unwrap().is_empty());
    // Deleting an already absent row is success too.
    store
        .append(
            AppendRequest::new(
                Id::new(),
                "remove-again",
                vec![draft(EventKind::VaultRemoved)],
            )
            .with_vault_writes(vec![VaultValueWrite::Delete { entry }]),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_vault_write_failure_rolls_back_the_whole_append() {
    let (_dir, home, store) = open().await;
    let mut connection = SqliteConnection::connect(home.as_path().to_string_lossy().as_ref())
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_vault_value BEFORE INSERT ON vault_values \
         BEGIN SELECT RAISE(ABORT, 'rejected'); END",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let command = Id::new();
    let entry = Id::new();

    let result = store
        .append(
            AppendRequest::new(command, "save", vec![draft(EventKind::UserJoined)])
                .with_vault_writes(vec![VaultValueWrite::Upsert {
                    entry,
                    owner: Id::new(),
                    sealed: Id::new(),
                    ciphertext: vec![1],
                }]),
        )
        .await;

    assert!(result.is_err());
    assert_eq!(store.last_seq().await.unwrap(), Seq::ZERO);
    assert!(store.command(command).await.unwrap().is_none());
    assert!(
        store
            .events_from(Seq::ZERO, 10)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    assert!(store.vault_values_for(&[entry]).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_malformed_vault_row_does_not_hide_healthy_entries() {
    let (_dir, home, store) = open().await;
    let healthy = Id::new();
    let bad_owner = Id::new();
    let bad_sealed = Id::new();
    store
        .append(
            AppendRequest::new(Id::new(), "save", vec![draft(EventKind::UserJoined)])
                .with_vault_writes(vec![VaultValueWrite::Upsert {
                    entry: healthy,
                    owner: Id::new(),
                    sealed: Id::new(),
                    ciphertext: vec![1, 2, 3],
                }]),
        )
        .await
        .unwrap();

    let mut connection = SqliteConnection::connect(home.as_path().to_string_lossy().as_ref())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO vault_values (entry, owner, sealed, ciphertext) \
         VALUES (?, 'not-an-id', ?, x'00')",
    )
    .bind(bad_owner.to_string())
    .bind(Id::new().to_string())
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO vault_values (entry, owner, sealed, ciphertext) \
         VALUES (?, ?, 'not-an-id', x'00')",
    )
    .bind(bad_sealed.to_string())
    .bind(Id::new().to_string())
    .execute(&mut connection)
    .await
    .unwrap();

    let values = store
        .vault_values_for(&[healthy, bad_owner, bad_sealed])
        .await
        .unwrap();

    assert_eq!(values.get(&healthy).unwrap().ciphertext, vec![1, 2, 3]);
    assert!(!values.contains_key(&bad_owner));
    assert!(!values.contains_key(&bad_sealed));
}

#[tokio::test]
async fn append_assigns_monotonic_sequences() {
    let (_dir, _home, store) = open().await;
    let result = store
        .append(request(vec![
            draft(EventKind::UserJoined),
            draft(EventKind::BotCreated),
            draft(EventKind::MessageAdded),
        ]))
        .await
        .unwrap();

    let seqs: Vec<i64> = result
        .events
        .iter()
        .map(|event| event.seq.as_i64())
        .collect();
    assert_eq!(seqs, vec![1, 2, 3]);
    assert!(!result.existing);
}

#[tokio::test]
async fn heal_command_actor_never_allows_another_user_to_hijack_legacy_or_unowned_receipts() {
    let (_dir, home, store) = open().await;
    let alice = Id::new();
    let bob = Id::new();
    let alice_cmd = Id::new();
    let alice_claim = Id::new();
    let unowned_cmd = Id::new();

    let mut raw = connect_raw(&home).await;
    for (cmd, result) in [
        (alice_cmd, serde_json::json!({"user": alice, "ok": true})),
        (
            alice_claim,
            serde_json::json!({"user": alice, "done": true}),
        ),
        (unowned_cmd, serde_json::json!({"ok": true})),
    ] {
        sqlx::query(
            "INSERT INTO commands (command_id, actor_id, fingerprint, first_seq, last_seq, result, created_at) \
             VALUES (?, NULL, 'fp:shared', 0, 0, ?, 1)",
        )
        .bind(cmd.to_string())
        .bind(result.to_string())
        .execute(&mut raw)
        .await
        .unwrap();
    }
    raw.close().await.unwrap();

    // Bob hitting record_command_result or claim_command with matching
    // (command_id, fingerprint) must be refused with CommandActorMismatch
    // and never hijack Alice's legacy row or claim an unowned row.
    let err = store
        .record_command_result(
            alice_cmd,
            "fp:shared".to_owned(),
            bob,
            serde_json::json!({"user": bob}),
        )
        .await;
    assert!(
        matches!(err, Err(StoreError::CommandActorMismatch(id)) if id == alice_cmd),
        "another user must be refused on Alice's unbackfilled receipt: {err:?}"
    );
    assert_eq!(
        store.command(alice_cmd).await.unwrap().unwrap().actor_id,
        None,
        "another user must not hijack Alice's unbackfilled receipt"
    );

    let err = store.claim_command(alice_claim, "fp:shared", bob).await;
    assert!(
        matches!(err, Err(StoreError::CommandActorMismatch(id)) if id == alice_claim),
        "claim_command must refuse a non-matching caller: {err:?}"
    );
    assert_eq!(
        store.command(alice_claim).await.unwrap().unwrap().actor_id,
        None,
        "claim_command must not heal actor_id for a non-matching caller"
    );

    let err = store
        .record_command_result(
            unowned_cmd,
            "fp:shared".to_owned(),
            bob,
            serde_json::json!({"ok": true}),
        )
        .await;
    assert!(
        matches!(err, Err(StoreError::CommandActorMismatch(id)) if id == unowned_cmd),
        "an unowned receipt without result[\"user\"] must refuse a user caller: {err:?}"
    );
    assert_eq!(
        store.command(unowned_cmd).await.unwrap().unwrap().actor_id,
        None,
        "an intentionally unowned receipt without result[\"user\"] must stay unowned"
    );

    // Alice herself, whose legacy result["user"] matches, heals cleanly.
    store
        .record_command_result(
            alice_cmd,
            "fp:shared".to_owned(),
            alice,
            serde_json::json!({"ok": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        store.command(alice_cmd).await.unwrap().unwrap().actor_id,
        Some(alice)
    );
    let healed = store
        .claim_command(alice_claim, "fp:shared", alice)
        .await
        .unwrap()
        .expect("existing row returned");
    assert_eq!(healed.actor_id, Some(alice));
    store.close().await.unwrap();
}

#[tokio::test]
async fn command_receipts_preserve_legacy_user_marker_only_while_pre_78_readers_remain() {
    use crate::store::QuotaPolicyWrite;

    let (_dir, home, store) = open().await;
    let actor = Id::new();
    let other_user = Id::new();

    // Simulate a rolling `--expand` Space whose min_reader_version is still 77.
    let mut raw = connect_raw(&home).await;
    sqlx::query("UPDATE meta SET value = '77' WHERE key = 'min_reader_version'")
        .execute(&mut raw)
        .await
        .unwrap();
    raw.close().await.unwrap();

    // 1. Append with actor & result lacking "user": live AppendResult stays clean
    // while stored SQL receipt carries "user" for N-1 replay compatibility.
    let append_cmd = Id::new();
    let appended = store
        .append(
            AppendRequest::new(append_cmd, "fp:append", vec![draft(EventKind::BotCreated)])
                .with_actor(actor)
                .with_result(serde_json::json!({"board": Id::new()})),
        )
        .await
        .unwrap();
    assert!(
        appended.result.as_ref().unwrap().get("user").is_none(),
        "live wire result stays clean without injecting non-contract user"
    );
    let stored = store.command(append_cmd).await.unwrap().unwrap();
    assert_eq!(stored.actor_id, Some(actor));
    assert_eq!(
        stored
            .result
            .as_ref()
            .and_then(|v| v.get("user"))
            .and_then(serde_json::Value::as_str),
        Some(actor.to_string().as_str()),
        "pre-78 rolling receipt preserves legacy user marker in SQL"
    );

    // 2. Existing "user" field (e.g. target user id) is never overwritten.
    let target_cmd = Id::new();
    store
        .record_command_result(
            target_cmd,
            "fp:target".to_owned(),
            actor,
            serde_json::json!({"user": other_user, "role": "admin"}),
        )
        .await
        .unwrap();
    let target_row = store.command(target_cmd).await.unwrap().unwrap();
    assert_eq!(target_row.actor_id, Some(actor));
    assert_eq!(
        target_row
            .result
            .as_ref()
            .and_then(|v| v.get("user"))
            .and_then(serde_json::Value::as_str),
        Some(other_user.to_string().as_str()),
        "pre-existing response user field must never be overwritten"
    );

    // 3. record_command_result, claim+settle, and zero-seq billing commands all preserve "user".
    let direct_cmd = Id::new();
    store
        .record_command_result(
            direct_cmd,
            "fp:direct".to_owned(),
            actor,
            serde_json::json!({"ok": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .command(direct_cmd)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap()["user"],
        serde_json::json!(actor)
    );

    let claim_cmd = Id::new();
    assert!(
        store
            .claim_command(claim_cmd, "fp:claim", actor)
            .await
            .unwrap()
            .is_none()
    );
    store
        .settle_command(claim_cmd, serde_json::json!({"computer": Id::new()}))
        .await
        .unwrap();
    assert_eq!(
        store
            .command(claim_cmd)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap()["user"],
        serde_json::json!(actor)
    );

    let quota_cmd = Id::new();
    store
        .set_quota_policy_with_command(
            QuotaPolicyWrite::SetDefaultMonthlyLimit {
                monthly_limit_micro_usd: None,
                updated_at: Timestamp::now().as_microseconds(),
                updated_by: Some(actor),
            },
            quota_cmd,
            "fp:quota".to_owned(),
            actor,
            serde_json::json!({"monthly_limit_micro_usd": null}),
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .command(quota_cmd)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap()["user"],
        serde_json::json!(actor)
    );

    // 3b. Confirming a pre-78 N-1 row (actor_id = NULL, legacy result["user"] = actor)
    // preserves the legacy user marker and heals actor_id.
    let legacy_pending_cmd = Id::new();
    let mut raw = connect_raw(&home).await;
    sqlx::query(
        "INSERT INTO commands (command_id, actor_id, fingerprint, first_seq, last_seq, result, created_at) \
         VALUES (?, NULL, 'fp:legacy-pending', 0, 0, ?, 1)",
    )
    .bind(legacy_pending_cmd.to_string())
    .bind(serde_json::json!({"user": actor, "status": "running"}).to_string())
    .execute(&mut raw)
    .await
    .unwrap();
    raw.close().await.unwrap();

    store
        .append(
            AppendRequest::new(
                Id::new(),
                "fp:confirm-legacy",
                vec![draft(EventKind::BotCreated)],
            )
            .with_confirmation(legacy_pending_cmd, serde_json::json!({"status": "done"})),
        )
        .await
        .unwrap();
    let confirmed_row = store.command(legacy_pending_cmd).await.unwrap().unwrap();
    assert_eq!(
        confirmed_row.actor_id,
        Some(actor),
        "confirming a pre-78 row heals actor_id from legacy result[\"user\"]"
    );
    assert_eq!(
        confirmed_row.result.unwrap()["user"],
        serde_json::json!(actor),
        "confirming a pre-78 row during rolling expand preserves legacy user marker"
    );

    // 4. Once contracted to schema 78, new receipts stop injecting "user".
    let mut raw = connect_raw(&home).await;
    sqlx::query("UPDATE meta SET value = '78' WHERE key = 'min_reader_version'")
        .execute(&mut raw)
        .await
        .unwrap();
    raw.close().await.unwrap();

    let clean_cmd = Id::new();
    store
        .record_command_result(
            clean_cmd,
            "fp:clean".to_owned(),
            actor,
            serde_json::json!({"ok": true}),
        )
        .await
        .unwrap();
    let clean_row = store.command(clean_cmd).await.unwrap().unwrap();
    assert_eq!(clean_row.actor_id, Some(actor));
    assert!(
        clean_row.result.unwrap().get("user").is_none(),
        "schema-78 contracted receipts must not inject non-contract user marker"
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_reader_pool_enforces_query_only() {
    use crate::store::shared::StoreTx;
    use neha_record::store::RecordBackend;

    let (_dir, home, store) = open().await;
    let sqlite = crate::store::sqlite::SqliteStore::open_with_options(
        &home,
        None,
        crate::store::sqlite::SqliteOpenOptions::fast_for_test(),
    )
    .await
    .unwrap();
    let error = sqlite
        .read_op(|mut exec| {
            Box::pin(async move {
                let mut q = exec.sql();
                q.push("INSERT INTO meta (key, value) VALUES ('read_only_probe', '1')");
                exec.execute(q).await.map_err(crate::store::SqlError::from)
            })
        })
        .await
        .expect_err("SQLite reader pool must reject writes via PRAGMA query_only = ON");
    assert!(
        error.to_string().to_ascii_lowercase().contains("readonly"),
        "expected SQLite readonly rejection, got: {error}"
    );
    sqlite.close().await.unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn a_reopened_store_returns_the_same_record() {
    let (_dir, home, store) = open().await;
    let recorded = store
        .append(request(vec![draft(EventKind::MessageAdded)]))
        .await
        .unwrap();
    store.close().await.unwrap();

    let store = Store::open_fast_for_test(&home).await.unwrap();
    let page = store.events_from(Seq::ZERO, 10).await.unwrap();

    assert_eq!(page.events, recorded.events);
    assert_eq!(page.next, recorded.events[0].seq);
    store.close().await.unwrap();
}

struct Collector(Vec<Event>);

impl Projection for Collector {
    fn apply(&mut self, event: &Event) -> Result<(), String> {
        self.0.push(event.clone());
        Ok(())
    }
}

async fn connect_raw(home: &Path) -> sqlx::SqliteConnection {
    sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home)
            .create_if_missing(false),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn replay_stops_at_a_future_version_of_a_known_kind() {
    let (_dir, home, store) = open().await;
    store
        .append(request(vec![draft(EventKind::UserJoined)]))
        .await
        .unwrap();
    let mut connection = connect_raw(&home).await;
    sqlx::query("UPDATE events SET version = 2 WHERE seq = 1")
        .execute(&mut connection)
        .await
        .unwrap();

    let mut collector = Collector(Vec::new());
    let error = store.replay(&mut collector).await;

    assert!(matches!(error, Err(StoreError::UpgradeRequired { .. })));
}

#[tokio::test]
async fn replay_stops_at_an_author_that_does_not_fit_the_kind() {
    let (_dir, home, store) = open().await;
    let message = draft(EventKind::MessageAdded);
    store.append(request(vec![message])).await.unwrap();
    let mut connection = connect_raw(&home).await;
    sqlx::query("UPDATE events SET author = ? WHERE seq = 1")
        .bind(serde_json::to_string(&Author::Bot(Id::new())).unwrap())
        .execute(&mut connection)
        .await
        .unwrap();

    let mut collector = Collector(Vec::new());
    let error = store.replay(&mut collector).await;

    assert!(matches!(error, Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn a_completion_confirms_its_command_in_one_transaction() {
    let (_dir, _home, store) = open().await;
    let starting = Id::new();
    let first = store
        .append(AppendRequest::new(
            starting,
            "start",
            vec![draft(EventKind::MessageAdded)],
        ))
        .await
        .unwrap();
    let completion = Id::new();
    store
        .append(
            AppendRequest::new(completion, "finish", vec![draft(EventKind::RunFinished)])
                .with_confirmation(starting, serde_json::json!({"status": "succeeded"})),
        )
        .await
        .unwrap();

    let record = store.command(starting).await.unwrap().unwrap();
    assert_eq!(record.result.unwrap()["status"], "succeeded");
    assert_eq!(record.last_seq, first.events.last().unwrap().seq);
}

#[tokio::test]
async fn an_unknown_or_expired_completion_warns_and_commits_the_events() {
    let (_dir, _home, store) = open().await;
    let before = store.last_seq().await.unwrap();

    let appended = store
        .append(
            AppendRequest::new(Id::new(), "finish", vec![draft(EventKind::RunFinished)])
                .with_confirmation(Id::new(), serde_json::json!({"status": "failed"})),
        )
        .await
        .unwrap();

    assert!(!appended.existing);
    assert_eq!(appended.last_seq, before.next().unwrap());
    assert_eq!(store.last_seq().await.unwrap(), before.next().unwrap());
}

#[tokio::test]
async fn an_event_that_does_not_fit_its_schema_is_rejected() {
    let (_dir, _home, store) = open().await;
    let before = store.last_seq().await.unwrap();
    let mut missing = draft(EventKind::MessageAdded);
    missing.data = serde_json::json!({"message": Id::new(), "chat": Id::new()});
    let mut extra = draft(EventKind::MessageAdded);
    extra.data["surprise"] = serde_json::json!(true);
    let mut wrong_type = draft(EventKind::ProviderAdded);
    wrong_type.data["models"][0]["context_limit"] = serde_json::json!("many");
    let mut bad_author = draft(EventKind::RunStarted);
    bad_author.author = Author::User(Id::new());

    for invalid in [missing, extra, wrong_type, bad_author] {
        let error = store.append(request(vec![invalid])).await;
        assert!(
            matches!(error, Err(StoreError::InvalidEvent(_))),
            "the record accepted invalid data"
        );
    }
    assert!(matches!(
        store
            .append(request(vec![draft(EventKind::MessageAdded).at_version(7)]))
            .await,
        Err(StoreError::UpgradeRequired { .. })
    ));
    assert_eq!(store.last_seq().await.unwrap(), before);
}

#[tokio::test]
async fn an_unknown_authority_event_stops_the_reader() {
    let (_dir, home, store) = open().await;
    insert_raw(&home, 50, "neha.future.authority", "authority").await;

    let error = store.events_from(Seq::ZERO, 10).await;

    assert!(matches!(error, Err(StoreError::UpgradeRequired { .. })));
}

#[tokio::test]
async fn an_old_skill_addition_without_companions_replays() {
    let (_dir, _home, store) = open().await;
    let mut old = draft(EventKind::SkillAdded);
    old.data.as_object_mut().unwrap().remove("references");
    old.data.as_object_mut().unwrap().remove("assets");
    store.append(request(vec![old])).await.unwrap();

    let mut collector = Collector(Vec::new());
    store.replay(&mut collector).await.unwrap();
    assert_eq!(collector.0.len(), 1);
    assert_eq!(collector.0[0].kind, EventKind::SkillAdded);
    assert!(collector.0[0].data.get("references").is_none());
    assert!(collector.0[0].data.get("assets").is_none());
}

#[tokio::test]
async fn skill_added_v2_replays_and_a_future_version_requires_an_upgrade() {
    let (_dir, home, store) = open().await;
    let before = store.last_seq().await.unwrap();
    for field in ["references", "assets"] {
        let mut invalid_v1 = draft(EventKind::SkillAdded);
        invalid_v1.data[field] = serde_json::json!([]);
        assert!(matches!(
            store.append(request(vec![invalid_v1])).await,
            Err(StoreError::InvalidEvent(_))
        ));
        assert_eq!(store.last_seq().await.unwrap(), before);
    }
    assert!(matches!(
        store
            .append(request(vec![draft(EventKind::SkillAdded).at_version(0)]))
            .await,
        Err(StoreError::InvalidEvent(_))
    ));
    assert_eq!(store.last_seq().await.unwrap(), before);

    let mut current = draft(EventKind::SkillAdded);
    current.data["references"] = serde_json::json!([
        {"name": "runbook.md", "sha256": "a".repeat(64)}
    ]);
    store
        .append(request(vec![current.at_version(2)]))
        .await
        .unwrap();
    let mut collector = Collector(Vec::new());
    store.replay(&mut collector).await.unwrap();
    assert_eq!(collector.0.len(), 1);
    assert_eq!(collector.0[0].version, 2);

    let future = draft(EventKind::SkillAdded).at_version(4);
    assert!(matches!(
        store.append(request(vec![future.clone()])).await,
        Err(StoreError::UpgradeRequired { .. })
    ));
    assert_eq!(store.last_seq().await.unwrap(), before.next().unwrap());
    let mut connection = connect_raw(&home).await;
    sqlx::query("UPDATE events SET version = 1 WHERE seq = 1")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(matches!(
        store.events_from(Seq::ZERO, 10).await,
        Err(StoreError::Corrupt(_))
    ));
    sqlx::query("UPDATE events SET version = 4 WHERE seq = 1")
        .execute(&mut connection)
        .await
        .unwrap();
    assert!(matches!(
        store.events_from(Seq::ZERO, 10).await,
        Err(StoreError::UpgradeRequired { .. })
    ));
}

#[tokio::test]
async fn an_unknown_presentation_event_is_skipped() {
    let (_dir, home, store) = open().await;
    insert_raw(&home, 50, "neha.future.progress", "presentation").await;

    let page = store.events_from(Seq::ZERO, 10).await.unwrap();

    assert!(page.events.is_empty());
    assert_eq!(page.next.as_i64(), 50);
}

#[tokio::test]
async fn replay_applies_events_in_order() {
    struct Collector(Vec<Event>);

    impl Projection for Collector {
        fn apply(&mut self, event: &Event) -> Result<(), String> {
            self.0.push(event.clone());
            Ok(())
        }
    }

    let (_dir, _home, store) = open().await;
    store
        .append(request(vec![
            draft(EventKind::UserJoined),
            draft(EventKind::MessageAdded),
        ]))
        .await
        .unwrap();
    let mut collector = Collector(Vec::new());

    let cursor = store.replay(&mut collector).await.unwrap();

    assert_eq!(collector.0.len(), 2);
    assert_eq!(collector.0[0].seq.as_i64(), 1);
    assert_eq!(collector.0[1].seq.as_i64(), 2);
    assert_eq!(cursor.as_i64(), 2);
}

#[tokio::test]
async fn a_reply_continuation_is_written_with_its_reply() {
    let (_dir, _home, store) = open().await;
    let run = Id::new();
    let user = Id::new();
    let bot = Id::new();
    let continuation = neha::Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "provider".to_owned(),
        model: "model".to_owned(),
        state: serde_json::json!({"blocks": [{"type": "thinking", "signature": "sig"}]}),
    };
    let reply = EventDraft::new(
        EventKind::RunReply,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "content": null,
            "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "true"}}],
            "usage": null,
        }),
    )
    .acting(user);
    store
        .append(
            AppendRequest::new(Id::new(), "run.reply", vec![reply]).with_continuation(
                ContinuationWrite {
                    run,
                    step: 1,
                    continuation: Some(continuation.clone()),
                },
            ),
        )
        .await
        .unwrap();

    assert_eq!(
        store.continuation(run, 1).await.unwrap(),
        Some(continuation.clone())
    );

    // A later failed retry of the same step clears the stale state.
    let reply = EventDraft::new(
        EventKind::RunReply,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 2,
            "content": null,
            "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "true"}}],
            "usage": null,
        }),
    )
    .acting(user);
    store
        .append(
            AppendRequest::new(Id::new(), "run.reply.2", vec![reply]).with_continuation(
                ContinuationWrite {
                    run,
                    step: 2,
                    continuation: Some(continuation),
                },
            ),
        )
        .await
        .unwrap();
    store
        .append(
            AppendRequest::new(
                Id::new(),
                "run.reply.2.clear",
                vec![
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        serde_json::json!({"run": run, "step": 2, "usage": null, "tool_calls": 1}),
                    )
                    .acting(user),
                ],
            )
            .with_continuation(ContinuationWrite {
                run,
                step: 2,
                continuation: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(store.continuation(run, 2).await.unwrap(), None);

    let finished = EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "status": "succeeded",
            "reply": Id::new(),
            "usage": null,
        }),
    )
    .acting(user);
    store
        .append(AppendRequest::new(
            Id::new(),
            "run.finished",
            vec![finished],
        ))
        .await
        .unwrap();
    assert_eq!(store.continuation(run, 1).await.unwrap(), None);
}

#[tokio::test]
async fn a_command_must_write_an_event() {
    let (_dir, _home, store) = open().await;

    let error = store.append(request(Vec::new())).await;

    assert!(matches!(error, Err(StoreError::EmptyCommand)));
}

#[tokio::test]
async fn a_newer_min_reader_version_refuses_to_reopen_the_record() {
    let (_dir, home, store) = open().await;
    store
        .set_min_reader_version(SCHEMA_VERSION + 1)
        .await
        .unwrap();
    store.close().await.unwrap();

    let error = Store::open_fast_for_test(&home).await.err().unwrap();

    assert!(matches!(
        error,
        StoreError::Schema(message)
            if message
                == crate::schema::SchemaError::ReaderTooNew {
                    found: SCHEMA_VERSION + 1,
                    supported: SCHEMA_VERSION,
                }
                .to_string()
    ));
}

#[tokio::test]
async fn a_compatible_min_reader_version_allows_the_record_to_reopen() {
    let (_dir, home, store) = open().await;
    store
        .set_min_reader_version(SCHEMA_VERSION - 1)
        .await
        .unwrap();
    store.close().await.unwrap();

    let reopened = Store::open_fast_for_test(&home).await.unwrap();

    assert_eq!(reopened.last_seq().await.unwrap(), Seq::ZERO);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn a_reader_outlives_the_writer_without_owning_it() {
    let (_dir, _home, store) = open().await;
    store
        .append(request(vec![draft(EventKind::UserJoined)]))
        .await
        .unwrap();
    let backend = Arc::downgrade(&store.backend());
    let reader = store.reader();

    drop(store);

    assert!(backend.upgrade().is_none());
    let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 1);
}

async fn insert_raw(home: &Path, seq: i64, kind: &str, class: &str) {
    let mut connection = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home)
            .create_if_missing(false),
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (?, ?, ?, 1, 0, ?, NULL, NULL, '{}')",
    )
    .bind(seq)
    .bind(kind)
    .bind(class)
    .bind(serde_json::to_string(&Author::User(Id::new())).unwrap())
    .execute(&mut connection)
    .await
    .unwrap();
}

#[tokio::test]
async fn v1_paused_and_user_stop_events_read_from_n_minus_one_records() {
    let (_dir, home, store) = open().await;
    let bot = Id::new();
    let owner = Id::new();
    let task = Id::new();
    let run = Id::new();
    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&home)
            .create_if_missing(false),
    )
    .await
    .unwrap();
    let rows = [
        (
            1_i64,
            "neha.run.finished",
            Author::Bot(bot),
            Some(owner),
            serde_json::json!({
                "run": run,
                "status": "cancelled",
                "reply": null,
                "usage": null,
                "error": null,
                "stop_cause": "user_stop",
                "tainted": false,
                "external_taint": false,
                "subagents_pending": false,
            }),
        ),
        (
            2_i64,
            "neha.task.state_changed",
            Author::User(owner),
            None,
            serde_json::json!({"task": task, "state": "paused", "by": owner}),
        ),
    ];
    for (seq, kind, author, acting, data) in rows {
        sqlx::query(
            "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
             VALUES (?, ?, 'authority', 1, 0, ?, ?, NULL, ?)",
        )
        .bind(seq)
        .bind(kind)
        .bind(serde_json::to_string(&author).unwrap())
        .bind(acting.map(|id| id.to_string()))
        .bind(data.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
    }
    connection.close().await.unwrap();

    let page = store.reader().events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 2, "both N-1 v1 events must read");
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::RunFinished && event.data["stop_cause"] == "user_stop"
    }));
    assert!(page.events.iter().any(|event| {
        event.kind == EventKind::TaskStateChanged && event.data["state"] == "paused"
    }));
}

#[tokio::test]
async fn routing_reads_requested_projection_rows_and_chunks_sqlite_ids() {
    let (_dir, home, store) = open().await;
    let pool = SqlitePool::connect(home.as_path().to_str().unwrap())
        .await
        .unwrap();
    let chat = Id::new();
    let group = Id::new();
    let bot = Id::new();
    let owner = Id::new();
    let acting = Id::new();
    let command = Id::new();
    let message = Id::new();
    let ids = (1..=1_001)
        .map(|number| {
            format!("00000000-0000-7000-8000-{number:012x}")
                .parse::<Id>()
                .unwrap()
        })
        .collect::<Vec<_>>();
    let approval = ids[0];
    let task = ids[0];
    let page = ids[0];

    sqlx::query(
        "WITH RECURSIVE numbers(number) AS (\
             VALUES(1) UNION ALL SELECT number + 1 FROM numbers WHERE number < 1001\
         )\
         INSERT INTO runs (\
             run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,\
              status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read,\
              usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json,\
              plan_json, delivered\
         )\
         SELECT printf('00000000-0000-7000-8000-%012x', number), ?, ?, ?, ?, ?, 'user', 0,\
                  'running', number, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', 0 \
         FROM numbers",
    )
    .bind(chat.to_string())
    .bind(bot.to_string())
    .bind(acting.to_string())
    .bind(command.to_string())
    .bind(message.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE numbers(number) AS (\
             VALUES(1) UNION ALL SELECT number + 1 FROM numbers WHERE number < 1001\
         )\
         INSERT INTO approvals (\
             approval_id, run_id, chat_id, bot_id, action_id, tool, summary, reason,\
             expired, seq, handoff, card_json\
         )\
         SELECT printf('00000000-0000-7000-8000-%012x', number),\
                printf('00000000-0000-7000-8000-%012x', number), ?, ?, ?,\
                'shell', 'summary', 'rule', 0, 1, 0, '{}' \
         FROM numbers",
    )
    .bind(chat.to_string())
    .bind(bot.to_string())
    .bind(Id::new().to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE numbers(number) AS (\
             VALUES(1) UNION ALL SELECT number + 1 FROM numbers WHERE number < 1001\
         )\
         INSERT INTO tasks (\
             task_id, group_id, root_message_id, thread_id, owner_id, state, created,\
             changed_seq, tags_json, needs_json\
         )\
         SELECT printf('00000000-0000-7000-8000-%012x', number), ?, ?, ?, ?,\
                'ready', 0, 1, '[]', '[]' \
         FROM numbers",
    )
    .bind(group.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(owner.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE numbers(number) AS (\
             VALUES(1) UNION ALL SELECT number + 1 FROM numbers WHERE number < 1001\
         )\
         INSERT INTO pages (\
             page_id, chat_id, owner_id, bot_id, title, access, read_only, current_version,\
             media_type, size, sha256, created, updated, seq\
         )\
         SELECT printf('00000000-0000-7000-8000-%012x', number), ?, ?, ?, 'Page', ?,\
                1, 1, 'text/html', 1, ?, 0, 0, 1 \
         FROM numbers",
    )
    .bind(chat.to_string())
    .bind(owner.to_string())
    .bind(bot.to_string())
    .bind(serde_json::to_string(&PageAccess::Space).unwrap())
    .bind("a".repeat(64))
    .execute(&pool)
    .await
    .unwrap();
    let thread_root = Id::new();
    sqlx::query(
        "WITH RECURSIVE numbers(number) AS (\
             VALUES(1) UNION ALL SELECT number + 1 FROM numbers WHERE number < 1001\
         )\
         INSERT INTO messages (\
             message_id, chat_id, thread_id, author, text, text_folded, at, seq,\
             runs_json, mentions_json, all_bots, compacted\
         )\
         SELECT printf('00000000-0000-7000-8000-%012x', number), ?, ?, ?, 'hi', 'hi', 0, number,\
                '[]', '[]', 0, 0 \
         FROM numbers",
    )
    .bind(group.to_string())
    .bind(thread_root.to_string())
    .bind(format!("user:{owner}"))
    .execute(&pool)
    .await
    .unwrap();

    let reader = store.reader();
    let routing = reader
        .routing_for(&RoutingIds {
            runs: ids[..1_000].to_vec(),
            approvals: ids[..1_000].to_vec(),
            tasks: ids[..1_000].to_vec(),
            pages: ids[..1_000].to_vec(),
            vault_requests: Vec::new(),
            messages: ids[..1_000].to_vec(),
        })
        .await
        .unwrap();
    assert_eq!(routing.runs.len(), 1_000);
    assert!(!routing.runs.contains_key(&ids[1_000]));
    assert_eq!(routing.approvals.len(), 1_000);
    assert!(!routing.approvals.contains_key(&ids[1_000]));
    assert_eq!(routing.tasks.len(), 1_000);
    assert!(!routing.tasks.contains_key(&ids[1_000]));
    assert_eq!(routing.pages.len(), 1_000);
    assert!(!routing.pages.contains_key(&ids[1_000]));
    assert_eq!(routing.message_threads.len(), 1_000);
    assert!(!routing.message_threads.contains_key(&ids[1_000]));
    assert_eq!(routing.message_threads.get(&ids[0]), Some(&thread_root));
    assert_eq!(routing.message_threads.get(&ids[999]), Some(&thread_root));
    let run = &routing.runs[&ids[999]];
    assert_eq!(run.chat, chat);
    assert_eq!(run.acting, acting);
    assert_eq!(run.message, message);
    assert_eq!(run.subagent_title, None);
    assert_eq!(run.thread_id, None);
    assert_eq!(routing.approvals[&approval].chat, chat);
    assert_eq!(routing.approvals[&approval].run, ids[0]);
    assert_eq!(routing.tasks[&task].group, group);
    assert_eq!(routing.pages[&page].owner, owner);
    assert_eq!(routing.pages[&page].access, PageAccess::Space);
    assert_eq!(routing.pages[&page].chat, chat);
    assert!(routing.pages[&page].read_only);

    let missing_id = Id::new();
    let missing = reader
        .routing_for(&RoutingIds {
            runs: vec![missing_id],
            approvals: vec![missing_id],
            tasks: vec![missing_id],
            pages: vec![missing_id],
            vault_requests: Vec::new(),
            messages: vec![missing_id],
        })
        .await
        .unwrap();
    assert!(missing.runs.is_empty());
    assert!(missing.approvals.is_empty());
    assert!(missing.tasks.is_empty());
    assert!(missing.pages.is_empty());
    assert!(missing.message_threads.is_empty());

    pool.close().await;
    store.close().await.unwrap();
}

#[tokio::test]
async fn unknown_thinking_levels_do_not_fail_a_metadata_batch() {
    let (_dir, home, store) = open().await;
    let pool = SqlitePool::connect(home.as_path().to_str().unwrap())
        .await
        .unwrap();
    let known = Id::new();
    let unknown = Id::new();
    for (run, level) in [(&known, "high"), (&unknown, "future-level")] {
        sqlx::query("INSERT INTO run_metadata (run, model_name, thinking_level) VALUES (?, ?, ?)")
            .bind(run.to_string())
            .bind("model")
            .bind(level)
            .execute(&pool)
            .await
            .unwrap();
    }

    let metadata = store.run_metadata(&[unknown, known]).await.unwrap();

    assert_eq!(metadata.len(), 2);
    assert_eq!(metadata[&unknown].thinking_level, None);
    assert_eq!(
        metadata[&known].thinking_level,
        Some(neha::surface::ThinkingLevel::High)
    );
    pool.close().await;
    store.close().await.unwrap();
}

#[tokio::test]
async fn reasoning_reads_bound_text_and_previews_over_their_limits() {
    let (_dir, home, store) = open().await;
    let pool = SqlitePool::connect(home.as_path().to_str().unwrap())
        .await
        .unwrap();
    let run = Id::new();
    let cases = [
        (1, "x".repeat(super::MAX_REASONING_BYTES + 1), String::new()),
        (
            2,
            "ok".to_owned(),
            "x".repeat(super::MAX_REASONING_PREVIEW_CHARS + 1),
        ),
    ];
    for (step, text, preview) in cases {
        sqlx::query(
            "INSERT INTO run_reasoning \
             (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
             VALUES (?, ?, ?, ?, ?, 0, 0)",
        )
        .bind(run.to_string())
        .bind(step)
        .bind(&text)
        .bind(&preview)
        .bind(text.len() as i64)
        .execute(&pool)
        .await
        .unwrap();
        // SQL bounds the returned fields: an oversized body is absent rather
        // than materialized and rejected, and an oversized preview is empty.
        let stored = store.reasoning(run, step).await.unwrap().unwrap();
        assert!(
            stored
                .row
                .text
                .as_deref()
                .is_none_or(|text| text.len() <= super::MAX_REASONING_BYTES)
        );
        assert!(stored.row.preview.chars().count() <= super::MAX_REASONING_PREVIEW_CHARS);
        let summaries = store.reasoning_summaries(run, &[step]).await.unwrap();
        let summary = &summaries[&step];
        assert!(summary.preview.chars().count() <= super::MAX_REASONING_PREVIEW_CHARS);
        assert_eq!(summary.provided, step == 2);
        if step == 2 {
            assert_eq!(stored.row.text.as_deref(), Some("ok"));
            assert_eq!(stored.row.preview, "");
        } else {
            assert_eq!(stored.row.text, None);
            assert_eq!(stored.row.preview, "");
        }
    }

    pool.close().await;
    store.close().await.unwrap();
}

#[tokio::test]
async fn reasoning_previews_with_a_nul_are_not_returned() {
    let (_dir, home, store) = open().await;
    let pool = SqlitePool::connect(home.as_path().to_str().unwrap())
        .await
        .unwrap();
    let run = Id::new();
    // SQLite's length() stops at NUL, so a guard that only counts characters
    // would let the long suffix through.
    let preview = format!("A\0{}", "x".repeat(super::MAX_REASONING_PREVIEW_CHARS + 40));
    sqlx::query(
        "INSERT INTO run_reasoning \
         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
         VALUES (?, 1, 'ok', ?, 2, 0, 0)",
    )
    .bind(run.to_string())
    .bind(&preview)
    .execute(&pool)
    .await
    .unwrap();

    let stored = store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.row.preview, "");
    let summaries = store.reasoning_summaries(run, &[1]).await.unwrap();
    assert_eq!(summaries[&1].preview, "");

    pool.close().await;
    store.close().await.unwrap();
}

#[tokio::test]
async fn work_plan_events_project_into_thread_and_chat_columns() {
    let (_dir, db_path, store) = open().await;
    let projected = store.open_projected().await.unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let group_root = Id::new();
    let chat_root = Id::new();
    let thread_run = Id::new();
    let chat_run = Id::new();
    let thread_command = Id::new();
    let chat_command = Id::new();
    let thread_entries = serde_json::json!([
        {"title": "Read the logs", "state": "done", "note": "found the cause"},
        {"title": "Ship the fix", "state": "doing"},
    ]);
    let chat_entries = serde_json::json!([
        {"title": "Draft the reply", "state": "doing", "note": "waiting on tests"}
    ]);
    let bot_draft = |kind: EventKind, data: serde_json::Value| {
        EventDraft::new(kind, Author::Bot(bot), data).acting(owner)
    };
    let user_draft =
        |kind: EventKind, data: serde_json::Value| EventDraft::new(kind, Author::User(owner), data);
    for events in [
        vec![
            user_draft(
                EventKind::UserJoined,
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            user_draft(
                EventKind::ComputerCreated,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/work-progress",
                }),
            ),
            user_draft(
                EventKind::BotCreated,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            user_draft(
                EventKind::ChatCreated,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            user_draft(
                EventKind::GroupCreated,
                serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            ),
            user_draft(
                EventKind::GroupMemberAdded,
                serde_json::json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner,
                }),
            ),
            user_draft(
                EventKind::MessageAdded,
                serde_json::json!({"message": group_root, "chat": group, "text": "start"}),
            ),
            user_draft(
                EventKind::MessageAdded,
                serde_json::json!({"message": chat_root, "chat": chat, "text": "hello"}),
            ),
        ],
        vec![
            bot_draft(
                EventKind::RunQueued,
                serde_json::json!({
                    "run": thread_run,
                    "chat": group,
                    "bot": bot,
                    "command": thread_command,
                    "message": group_root,
                }),
            ),
            bot_draft(
                EventKind::RunStarted,
                serde_json::json!({
                    "run": thread_run,
                    "chat": group,
                    "bot": bot,
                    "command": thread_command,
                    "message": group_root,
                }),
            ),
            bot_draft(
                EventKind::RunReply,
                serde_json::json!({
                    "run": thread_run,
                    "step": 1,
                    "content": "Working.",
                    "calls": [{
                        "call": "plan-call",
                        "tool": neha::tool::PLAN,
                        "arguments": {"entries": thread_entries},
                    }],
                }),
            ),
            bot_draft(
                EventKind::PlanUpdated,
                serde_json::json!({
                    "chat": group,
                    "thread": group_root,
                    "run": thread_run,
                    "step": 1,
                    "call": "plan-call",
                    "entries": thread_entries,
                }),
            ),
            bot_draft(
                EventKind::RunQueued,
                serde_json::json!({
                    "run": chat_run,
                    "chat": chat,
                    "bot": bot,
                    "command": chat_command,
                    "message": chat_root,
                }),
            ),
            bot_draft(
                EventKind::RunStarted,
                serde_json::json!({
                    "run": chat_run,
                    "chat": chat,
                    "bot": bot,
                    "command": chat_command,
                    "message": chat_root,
                }),
            ),
            bot_draft(
                EventKind::RunReply,
                serde_json::json!({
                    "run": chat_run,
                    "step": 1,
                    "content": "Working.",
                    "calls": [{
                        "call": "plan-call",
                        "tool": neha::tool::PLAN,
                        "arguments": {"entries": chat_entries},
                    }],
                }),
            ),
            bot_draft(
                EventKind::PlanUpdated,
                serde_json::json!({
                    "chat": chat,
                    "run": chat_run,
                    "step": 1,
                    "call": "plan-call",
                    "entries": chat_entries,
                }),
            ),
        ],
    ] {
        projected
            .append(AppendRequest::new(Id::new(), "fingerprint", events))
            .await
            .unwrap();
    }

    let mut connection = connect_raw(&db_path).await;
    let thread: (Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT plan_json, plan_updated_at, plan_updated_by FROM threads WHERE thread_id = ?",
    )
    .bind(group_root.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(thread.0.as_deref().unwrap()).unwrap(),
        thread_entries
    );
    assert!(thread.1.is_some(), "a Thread plan write records its time");
    assert_eq!(thread.2.as_deref(), Some(bot.to_string().as_str()));
    let chat_row: (Option<String>, Option<i64>) =
        sqlx::query_as("SELECT work_plan_json, work_plan_updated_at FROM chats WHERE chat_id = ?")
            .bind(chat.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(chat_row.0.as_deref().unwrap()).unwrap(),
        chat_entries
    );
    assert!(chat_row.1.is_some(), "a Chat plan write records its time");
    connection.close().await.unwrap();

    // A User clear names no Run and clears both surfaces once their Runs end.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "fingerprint",
            vec![
                bot_draft(
                    EventKind::RunFinished,
                    serde_json::json!({
                        "run": thread_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                    }),
                ),
                bot_draft(
                    EventKind::RunFinished,
                    serde_json::json!({
                        "run": chat_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                    }),
                ),
                user_draft(
                    EventKind::PlanUpdated,
                    serde_json::json!({
                        "chat": group,
                        "thread": group_root,
                        "entries": [],
                    }),
                ),
                user_draft(
                    EventKind::PlanUpdated,
                    serde_json::json!({"chat": chat, "entries": []}),
                ),
            ],
        ))
        .await
        .unwrap();
    let mut connection = connect_raw(&db_path).await;
    let thread: (Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT plan_json, plan_updated_at, plan_updated_by FROM threads WHERE thread_id = ?",
    )
    .bind(group_root.to_string())
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(thread, (None, None, None));
    let chat_row: (Option<String>, Option<i64>) =
        sqlx::query_as("SELECT work_plan_json, work_plan_updated_at FROM chats WHERE chat_id = ?")
            .bind(chat.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(chat_row, (None, None));
}

#[tokio::test]
async fn task_created_origin_reads_projection_columns_and_fails_closed() {
    let (_dir, home, store) = open().await;
    let missing_taint = Id::new();
    let clean = Id::new();
    let origin = Id::new();
    let mut connection = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home.as_path())
            .create_if_missing(false),
    )
    .await
    .unwrap();
    for (task, taint, origin_message) in [
        (missing_taint, None, None),
        (clean, Some(0_i64), Some(origin)),
    ] {
        sqlx::query(
            "INSERT INTO tasks (task_id, group_id, root_message_id, thread_id, owner_id, \
             state, created, changed_seq, tags_json, needs_json, external_taint, \
             origin_message_id) VALUES (?, ?, ?, ?, ?, 'ready', 1, 1, '[]', '[]', ?, ?)",
        )
        .bind(task.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(taint)
        .bind(origin_message.map(|id| id.to_string()))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    connection.close().await.unwrap();

    assert_eq!(
        store
            .reader()
            .task_created_origin(missing_taint)
            .await
            .unwrap(),
        Some(neha_record::store::TaskCreatedOrigin {
            origin_message: None,
            external_taint: true,
        }),
        "a Task whose taint fact is missing must fail closed as tainted"
    );
    assert_eq!(
        store.reader().task_created_origin(clean).await.unwrap(),
        Some(neha_record::store::TaskCreatedOrigin {
            origin_message: Some(origin),
            external_taint: false,
        })
    );
    assert!(
        store
            .reader()
            .task_created_origin(Id::new())
            .await
            .unwrap()
            .is_none(),
        "a Task row that does not exist has no facts"
    );
}

#[tokio::test]
async fn run_projection_columns_drive_locale_and_origin_automation() {
    let (_dir, home, store) = open().await;
    let chat = Id::new();
    let other_chat = Id::new();
    let empty_chat = Id::new();
    let user = Id::new();
    let other_user = Id::new();
    let work = Id::new();
    let run_with_locale = Id::new();
    let later_without_locale = Id::new();
    let other_chat_run = Id::new();
    let other_user_run = Id::new();
    let blank_locale_run = Id::new();
    let automation_run = Id::new();
    let plain_run = Id::new();
    let mut connection = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home.as_path())
            .create_if_missing(false),
    )
    .await
    .unwrap();
    for (run, chat_id, acting, seq, locale, origin_automation) in [
        (run_with_locale, chat, user, 1, Some("en-US"), None),
        (later_without_locale, chat, user, 2, None, None),
        (other_chat_run, other_chat, user, 3, Some("zh-CN"), None),
        (other_user_run, chat, other_user, 4, Some("zh-CN"), None),
        (blank_locale_run, empty_chat, user, 5, Some(""), None),
        (automation_run, chat, user, 6, None, Some(work)),
        (plain_run, chat, user, 7, None, None),
    ] {
        sqlx::query(
            "INSERT INTO runs (run_id, chat_id, bot_id, acting_id, command_id, message_id, \
             origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
             usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
             usage_web_search_requests, steps_json, plan_json, delivered, locale, \
             origin_automation_id) \
             VALUES (?, ?, ?, ?, ?, ?, 'user', 0, 'succeeded', ?, 0, 0, 0, 0, 0, 0, 0, 0, \
                     '[]', '[]', 0, ?, ?)",
        )
        .bind(run.to_string())
        .bind(chat_id.to_string())
        .bind(Id::new().to_string())
        .bind(acting.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(seq)
        .bind(locale)
        .bind(origin_automation.map(|id| id.to_string()))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    connection.close().await.unwrap();

    assert_eq!(
        store.reader().last_run_locale(chat, user).await.unwrap(),
        Some("en-US".to_owned()),
        "a later Run without a locale must not erase the last recorded locale"
    );
    assert_eq!(
        store
            .reader()
            .last_run_locale(other_chat, user)
            .await
            .unwrap(),
        Some("zh-CN".to_owned()),
        "another Chat must not affect `(chat, acting)`"
    );
    assert_eq!(
        store
            .reader()
            .last_run_locale(chat, other_user)
            .await
            .unwrap(),
        Some("zh-CN".to_owned()),
        "another acting User must not affect `(chat, acting)`"
    );
    assert_eq!(
        store
            .reader()
            .last_run_locale(empty_chat, user)
            .await
            .unwrap(),
        None,
        "a blank locale reads as none"
    );
    assert_eq!(
        store
            .reader()
            .last_run_locale(Id::new(), user)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .reader()
            .run_origin_automation(automation_run, Seq::ZERO)
            .await
            .unwrap(),
        Some(work)
    );
    assert_eq!(
        store
            .reader()
            .run_origin_automation(plain_run, Seq::ZERO)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .reader()
            .run_origin_automation(Id::new(), Seq::ZERO)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn automation_admissions_count_quiet_checks_by_queued_at_without_events() {
    let (_dir, home, store) = open().await;
    let chat = Id::new();
    let bot = Id::new();
    let acting = Id::new();
    let scheduled = 555_i64;
    let work_in = Id::new();
    let work_before = Id::new();
    let work_after = Id::new();
    let work_fired = Id::new();
    let run_in = Id::new();
    let run_before = Id::new();
    let run_after = Id::new();
    let run_fired = Id::new();
    let run_nonquiet = Id::new();
    let run_other_origin = Id::new();
    let run_no_schedule = Id::new();
    let mut connection = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home.as_path())
            .create_if_missing(false),
    )
    .await
    .unwrap();
    for (index, (run, origin, quiet, work, at, queued_at)) in [
        (
            run_in,
            "automation",
            1_i64,
            Some(work_in),
            Some(scheduled),
            Some(200_i64),
        ),
        (
            run_before,
            "automation",
            1,
            Some(work_before),
            Some(scheduled),
            Some(100),
        ),
        (
            run_after,
            "automation",
            1,
            Some(work_after),
            Some(scheduled),
            Some(201),
        ),
        (
            run_fired,
            "automation",
            1,
            Some(work_fired),
            Some(scheduled),
            Some(200),
        ),
        (
            run_nonquiet,
            "automation",
            0,
            Some(Id::new()),
            Some(scheduled),
            Some(200),
        ),
        (
            run_other_origin,
            "user",
            1,
            Some(Id::new()),
            Some(scheduled),
            Some(200),
        ),
        (
            run_no_schedule,
            "automation",
            1,
            Some(Id::new()),
            None,
            Some(200),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO runs (run_id, chat_id, bot_id, acting_id, command_id, message_id, \
             origin, quiet, standing_work_id, standing_scheduled_at, status, seq, usage_seq, \
             cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
             usage_output, usage_reasoning, usage_web_search_requests, steps_json, plan_json, \
             delivered, queued_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'succeeded', ?, 0, 0, 0, 0, 0, 0, 0, 0, \
                     '[]', '[]', 0, ?)",
        )
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(acting.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(origin)
        .bind(quiet)
        .bind(work.map(|id| id.to_string()))
        .bind(at)
        .bind(index as i64 + 1)
        .bind(queued_at)
        .execute(&mut connection)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO standing_firings (work_id, scheduled_at, fired_at, seq, outcome_json) \
         VALUES (?, ?, 0, NULL, '{}')",
    )
    .bind(work_fired.to_string())
    .bind(scheduled)
    .execute(&mut connection)
    .await
    .unwrap();
    connection.close().await.unwrap();

    let since = Timestamp::from_microseconds(100).unwrap();
    let until = Timestamp::from_microseconds(200).unwrap();
    assert_eq!(
        store
            .reader()
            .automation_admissions_in_window(since, until, None)
            .await
            .unwrap(),
        1,
        "only the unfired quiet Run whose queued_at is in (100, 200] counts"
    );
    assert_eq!(
        store
            .reader()
            .automation_admissions_in_window(since, until, Some(run_in))
            .await
            .unwrap(),
        0,
        "excluding the quiet check frees its admission slot"
    );
}

#[tokio::test]
async fn run_input_messages_reads_run_steers_window_in_sequence_order() {
    let (_dir, home, store) = open().await;
    let run_a = Id::new();
    let run_b = Id::new();
    let run_c = Id::new();
    let msg1 = Id::new();
    let msg2 = Id::new();
    let msg3 = Id::new();
    let msg4 = Id::new();
    let msg_question = Id::new();
    let mut connection = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home.as_path())
            .create_if_missing(false),
    )
    .await
    .unwrap();
    for (run, message, seq) in [
        (run_a, msg1, 100_i64),
        (run_a, msg2, 200),
        (run_a, msg3, 300),
        (run_b, msg4, 150),
        (run_c, msg_question, 250),
    ] {
        sqlx::query("INSERT INTO run_steers (run_id, message_id, seq) VALUES (?, ?, ?)")
            .bind(run.to_string())
            .bind(message.to_string())
            .bind(seq)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO questions (question_id, run_id, chat_id, bot_id, acting_id, step, call, \
         input_json, answer_id, expired, closed, seq) \
         VALUES (?, ?, ?, ?, ?, 1, 'q', '{}', ?, 0, 0, 1)",
    )
    .bind(Id::new().to_string())
    .bind(run_c.to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(Id::new().to_string())
    .bind(msg_question.to_string())
    .execute(&mut connection)
    .await
    .unwrap();
    connection.close().await.unwrap();

    let reader = store.reader();
    let windowed = reader
        .run_input_messages(
            vec![run_a, run_b],
            Seq::from_i64(100).unwrap(),
            Seq::from_i64(250).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        windowed.get(&run_a).cloned().unwrap_or_default(),
        vec![msg2]
    );
    assert_eq!(
        windowed.get(&run_b).cloned().unwrap_or_default(),
        vec![msg4]
    );

    let all = reader
        .run_input_messages(vec![run_a, run_b], Seq::ZERO, Seq::from_i64(300).unwrap())
        .await
        .unwrap();
    assert_eq!(
        all.get(&run_a).cloned().unwrap_or_default(),
        vec![msg1, msg2, msg3],
        "steers are ordered by event seq ascending"
    );
    assert_eq!(all.get(&run_b).cloned().unwrap_or_default(), vec![msg4]);

    let deduped = reader
        .run_input_messages(vec![run_c], Seq::ZERO, Seq::from_i64(300).unwrap())
        .await
        .unwrap();
    assert_eq!(
        deduped.get(&run_c).cloned().unwrap_or_default(),
        vec![msg_question],
        "a Question answer that is also a steer Message appears once"
    );

    assert!(
        reader
            .run_input_messages(
                vec![run_a],
                Seq::from_i64(100).unwrap(),
                Seq::from_i64(100).unwrap()
            )
            .await
            .unwrap()
            .is_empty(),
        "an empty `(min_seq, max_seq]` window reads no steer"
    );
    assert!(
        reader
            .run_input_messages(Vec::new(), Seq::ZERO, Seq::from_i64(300).unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_message_row_without_files_json_reads_its_single_file() {
    let (_dir, home, store) = open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let file = Id::new();
    let message = Id::new();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    store
        .append(request(vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                serde_json::json!({
                    "file": file,
                    "chat": chat,
                    "name": "notes.txt",
                    "media_type": "text/plain",
                    "size": 3,
                    "sha256": sha,
                }),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": message,
                    "chat": chat,
                    "text": "legacy",
                    "file": file,
                }),
            ),
        ]))
        .await
        .unwrap();
    rebuild_offline(&store).await;
    let mut connection = connect_raw(&home).await;
    sqlx::query("UPDATE messages SET files_json = NULL WHERE message_id = ?")
        .bind(message.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
    drop(connection);

    let messages = store
        .reader()
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].file, Some(file));
    assert_eq!(
        messages[0].files,
        vec![file],
        "a NULL files_json falls back to the legacy file_id"
    );
}

#[tokio::test]
async fn a_message_source_channel_projects_and_a_null_row_reads_none() {
    let (_dir, home, store) = open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let weixin = Id::new();
    let telegram = Id::new();
    let legacy = Id::new();
    store
        .append(request(vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "managed",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": weixin,
                    "chat": chat,
                    "text": "from WeChat",
                    "source_channel": "weixin",
                }),
            )
            .at_version(6),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": telegram,
                    "chat": chat,
                    "text": "from Telegram",
                    "source_channel": "telegram",
                }),
            )
            .at_version(6),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": legacy,
                    "chat": chat,
                    "text": "typed in Neha",
                }),
            ),
        ]))
        .await
        .unwrap();
    rebuild_offline(&store).await;

    let messages = store
        .reader()
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    let channel_of = |message: Id| {
        messages
            .iter()
            .find(|view| view.id == message)
            .and_then(|view| view.source_channel)
    };
    assert_eq!(
        channel_of(weixin),
        Some(neha::record::MessageSourceChannel::Weixin)
    );
    assert_eq!(
        channel_of(telegram),
        Some(neha::record::MessageSourceChannel::Telegram)
    );
    assert_eq!(channel_of(legacy), None);

    // A row written before the column existed reads as no attribution.
    let mut connection = connect_raw(&home).await;
    sqlx::query("UPDATE messages SET source_channel = NULL WHERE message_id = ?")
        .bind(weixin.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
    drop(connection);
    let messages = store
        .reader()
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .find(|view| view.id == weixin)
            .and_then(|view| view.source_channel),
        None,
        "a NULL source_channel reads as no attribution"
    );

    // Rebuilding the projection restores it from the recorded event.
    rebuild_offline(&store).await;
    let messages = store
        .reader()
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .find(|view| view.id == weixin)
            .and_then(|view| view.source_channel),
        Some(neha::record::MessageSourceChannel::Weixin),
        "the record is the authority for the attribution"
    );
}

#[cfg(not(feature = "postgres"))]
#[tokio::test]
async fn verify_postgres_database_reports_unsupported_backend_without_the_feature() {
    let Err(error) =
        crate::store::verify_postgres_database("postgres://localhost/neha", Some(Id::new())).await
    else {
        panic!("a build without PostgreSQL support must not verify a PostgreSQL database");
    };
    assert!(matches!(error, crate::store::SqlError::UnsupportedBackend));
}
