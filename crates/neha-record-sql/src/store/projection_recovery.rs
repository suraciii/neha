//! Recovery behavior through the real ProjectedStore open/append entry points.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record::projection::ProjectionTable;
#[cfg(feature = "postgres")]
use neha_record::state::State;
use serde_json::json;
use sqlx::Row;
use sqlx::{Value, ValueRef};
use tempfile::tempdir;

use super::{AppendRequest, ProjectedStore, Store, StoreError};

const REPLAY_AUTHORITY_EVENTS: usize = 260;

fn sqlite_db_path(directory: &Path) -> PathBuf {
    directory.join("space.db")
}

async fn sqlite_fixture() -> (tempfile::TempDir, PathBuf, Arc<Store>, Arc<ProjectedStore>) {
    let directory = tempdir().unwrap();
    let db = sqlite_db_path(directory.path());
    let record = Arc::new(Store::open(&db).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    (directory, db, record, projected)
}

async fn sqlite_pool(directory: &tempfile::TempDir) -> sqlx::SqlitePool {
    let url = format!("sqlite://{}", sqlite_db_path(directory.path()).display());
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap()
}

/// Runs the offline migration seq0 rebuild transaction used as the PostgreSQL
/// parity oracle now that runtime open no longer rebuilds projections.
#[cfg(feature = "postgres")]
async fn offline_pg_rebuild(pool: &sqlx::PgPool, space: Id) -> (State, Seq) {
    let mut tx = crate::db::ScopedPgTx::begin_space_tx(pool, space)
        .await
        .unwrap();
    let rebuilt = crate::store::projection_metadata::rebuild_projections_in_tx(&mut tx.exec())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    rebuilt
}

#[cfg(feature = "postgres")]
async fn postgres_marker(pool: &sqlx::PgPool, space: Id, key: &str) -> Option<String> {
    let mut tx = crate::db::ScopedPgTx::begin_read(pool, space)
        .await
        .unwrap();
    sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = $2")
        .bind(*space.as_uuid())
        .bind(key)
        .fetch_optional(tx.conn_mut())
        .await
        .unwrap()
}

fn joined(user: Id, name: &str) -> EventDraft {
    EventDraft::new(
        EventKind::UserJoined,
        Author::User(user),
        json!({"display_name":name,"is_admin":false}),
    )
}

fn invitation() -> EventDraft {
    EventDraft::new(
        EventKind::InvitationChanged,
        Author::User(Id::new()),
        json!({}),
    )
}

fn gap_after(authority_count: usize) -> bool {
    authority_count.is_multiple_of(50) || authority_count == 256
}

fn recovery_corpus() -> Vec<EventDraft> {
    let owner = Id::new();
    let skill = Id::new();
    let group = Id::new();
    let message = Id::new();
    vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::SkillAdded,
            Author::User(owner),
            json!({
                "skill":skill,"library":"space","name":"recovery-skill",
                "description":"Recovery skill","body":"Recover the projection."
            }),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group":group,"owner":owner,"name":"Recovery"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":message,"chat":group,"text":"Recovery needle"}),
        ),
    ]
}

struct ParityIds {
    parent_run: Id,
    child_run: Id,
    subagent: Id,
    screenshot_run: Id,
    cascade_run: Id,
    member_run: Id,
    foreign_run: Id,
    root: Id,
    vault: [Id; 3],
    replacement_vault: Id,
    /// The Pages whose public links the corpus enables, replaces, revokes,
    /// and cascades away: `[delete, transfer, archive]`.
    public_link_pages: [Id; 3],
    /// The Bot whose template link is published and updated across batches.
    template_link_bot: Id,
    /// The Bot whose template link ends tombstoned.
    template_link_tombstone_bot: Id,
    /// The Bot whose template link is removed by its deletion cascade.
    template_link_deleted_bot: Id,
}

/// A lowercase hex SHA-256-shaped public-link token digest for the corpus.
fn public_link_token(number: u8) -> String {
    format!("{number:064x}")
}

type SqliteSubagentRunRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);

fn run_start(run: Id, chat: Id, bot: Id, message: Id, acting: Id) -> Vec<EventDraft> {
    let queued = json!({
        "run":run,"chat":chat,"bot":bot,"command":Id::new(),"message":message,
    });
    vec![
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued.clone()).acting(acting),
        EventDraft::new(EventKind::RunStarted, Author::Bot(bot), queued).acting(acting),
    ]
}

fn approval_run(bot: Id, computer: Id, group: Id, root: Id, acting: Id) -> Vec<EventDraft> {
    let run = Id::new();
    let action = Id::new();
    let approval = Id::new();
    let mut drafts = run_start(run, group, bot, root, acting);
    drafts.extend([
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run":run,"step":1,"action":action,"tool":"shell",
                "arguments":{"command":"true"},
            }),
        )
        .acting(acting),
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            json!({
                "approval":approval,"run":run,"bot":bot,"computer":computer,
                "chat":group,"acting":acting,"action":action,"index":0,"step":1,
                "call":"call-1","tool":"shell","arguments":{"command":"true"},
                "summary":"shell: true","reason":"first_use_local","lasting_scope":null,
                "cautions":["not_undoable"],"handoff":false,
            }),
        )
        .acting(acting),
        EventDraft::new(
            EventKind::ApprovalDecided,
            Author::User(acting),
            json!({
                "approval":approval,"run":run,"allow":true,"lasting":false,"user":acting,
            }),
        )
        .acting(acting),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run":run,"status":"succeeded","usage":null,"reply":null}),
        )
        .acting(acting),
    ]);
    drafts
}

fn parity_corpus() -> (Vec<Vec<EventDraft>>, ParityIds) {
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let approval_a = Id::new();
    let approval_b = Id::new();
    let approval_c = Id::new();
    let archivist_bot = Id::new();
    let computer = Id::new();
    let approval_a_computer = Id::new();
    let approval_b_computer = Id::new();
    let approval_c_computer = Id::new();
    let archivist_computer = Id::new();
    let chat = Id::new();
    let member_chat = Id::new();
    let archive_chat = Id::new();
    let group = Id::new();
    let deleted_group = Id::new();
    let root = Id::new();
    let deleted_root = Id::new();
    let parent_run = Id::new();
    let child_run = Id::new();
    let subagent = Id::new();
    let screenshot_run = Id::new();
    let cascade_run = Id::new();
    let cascade_action = Id::new();
    let member_run = Id::new();
    let member_action = Id::new();
    let member_message = Id::new();
    let foreign_chat = Id::new();
    let foreign_message = Id::new();
    let foreign_run = Id::new();
    let foreign_action = Id::new();
    let foreign_command = Id::new();
    let legacy_run = Id::new();
    let work = Id::new();
    let task = Id::new();
    let deleted_task = Id::new();
    let memory = Id::new();
    let delete_page = Id::new();
    let transfer_page = Id::new();
    let archive_page = Id::new();
    let vault = [Id::new(), Id::new(), Id::new()];
    let replacement_vault = Id::new();
    let ids = ParityIds {
        parent_run,
        child_run,
        subagent,
        screenshot_run,
        cascade_run,
        member_run,
        foreign_run,
        root,
        vault,
        replacement_vault,
        public_link_pages: [delete_page, transfer_page, archive_page],
        template_link_bot: bot,
        template_link_tombstone_bot: approval_b,
        template_link_deleted_bot: approval_a,
    };

    let mut setup = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name":"Owner","is_admin":true}),
        ),
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(member),
            json!({"display_name":"Member","is_admin":false}),
        ),
    ];
    for (id, workspace) in [
        (computer, "/tmp/main"),
        (approval_a_computer, "/tmp/approval-a"),
        (approval_b_computer, "/tmp/approval-b"),
        (approval_c_computer, "/tmp/approval-c"),
        (archivist_computer, "/tmp/archivist"),
    ] {
        setup.push(EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer":id,"owner":owner,"kind":"hosted","workspace":workspace}),
        ));
    }
    setup.extend([
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot":bot,"owner":owner,"name":"Main","computer":computer,"chat":chat}),
        ),
        EventDraft::new(
            EventKind::BotAccessChanged,
            Author::User(owner),
            json!({"bot":bot,"access":{"kind":"everyone"}}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat":chat,"owner":owner,"bot":bot}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(member),
            json!({"chat":member_chat,"owner":member,"bot":bot}),
        ),
    ]);
    for (approval_bot, approval_computer) in [
        (approval_a, approval_a_computer),
        (approval_b, approval_b_computer),
        (approval_c, approval_c_computer),
    ] {
        setup.push(EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot":approval_bot,"owner":owner,"name":"Approval",
                "computer":approval_computer,"chat":Id::new(),
            }),
        ));
    }
    setup.extend([
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(member),
            json!({
                "bot":archivist_bot,"owner":member,"name":"Archivist",
                "computer":archivist_computer,"chat":archive_chat,
            }),
        ),
        EventDraft::new(
            EventKind::BotAccessChanged,
            Author::User(member),
            json!({"bot":archivist_bot,"access":{"kind":"everyone"}}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat":archive_chat,"owner":owner,"bot":archivist_bot}),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group":group,"owner":owner,"name":"Project"}),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group":deleted_group,"owner":owner,"name":"Temporary"}),
        ),
    ]);
    for member_bot in [bot, approval_a, approval_b, approval_c] {
        setup.push(EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group":group,"member":{"kind":"bot","id":member_bot},"added_by":owner,
            }),
        ));
    }
    setup.extend([
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({"group":group,"member":{"kind":"user","id":member},"added_by":owner}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":root,"chat":group,"text":"Root 中文 %_\\"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({"message":Id::new(),"chat":group,"text":"Reply","reply_to":root}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":deleted_root,"chat":deleted_group,"text":"Deleted group root"}),
        ),
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            json!({
                "file":Id::new(),"chat":chat,"name":"Grüße.csv","media_type":"text/csv",
                "size":7,"sha256":"a".repeat(64),
            }),
        ),
        EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            json!({
                "work":work,"bot":bot,"creator":owner,"conversation":group,
                "name":"Watch","trigger":{"kind":"schedule","every_seconds":900},
                "prompt":"Check","time_zone":"UTC",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task":task,"group":group,"root_message":root,"owner":owner,
                "tags":["project"],"needs":[],"state":"ready",
            }),
        ),
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task":deleted_task,"group":deleted_group,"root_message":deleted_root,
                "owner":owner,"tags":[],"needs":[],"state":"ready",
            }),
        ),
        EventDraft::new(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            json!({
                "memory":memory,"bot":bot,"kind":"note","scope":"owner",
                "author":bot,"author_bot":true,"acting":owner,"source":root,
                "source_kind":"message","text":"Remember this","replaces":[],
            }),
        )
        .acting(owner),
    ]);
    for (index, entry) in vault.into_iter().enumerate() {
        setup.push(
            EventDraft::new(
                EventKind::VaultSaved,
                Author::User(owner),
                json!({
                    "entry":entry,"owner":owner,"kind":"secret","name":format!("vault-{index}"),
                    "label":format!("Vault {index}"),"hint":"used by a Bot",
                    "bots":"all",
                }),
            )
            .acting(owner),
        );
    }
    for (index, (page, source_chat, page_bot, acting, title)) in [
        (delete_page, chat, bot, owner, "Delete"),
        (transfer_page, member_chat, bot, member, "Transfer"),
        (archive_page, archive_chat, archivist_bot, owner, "Archive"),
    ]
    .into_iter()
    .enumerate()
    {
        setup.push(
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(page_bot),
                json!({
                    "page":page,"owner":acting,"bot":page_bot,
                    "source_chat":source_chat,"title":title,
                }),
            )
            .acting(acting),
        );
        setup.push(EventDraft::new(
            EventKind::PagePublicLinkEnabled,
            Author::User(acting),
            json!({"page": page, "token_hash": public_link_token(index as u8 + 1)}),
        ));
        setup.push(
            EventDraft::new(
                EventKind::PageSaved,
                Author::Bot(page_bot),
                json!({
                    "page":page,"version":1,"media_type":"text/html","size":5,
                    "sha256":"b".repeat(64),
                }),
            )
            .acting(acting),
        );
    }
    setup.extend([
        EventDraft::new(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            json!({"bot": bot, "token_hash": public_link_token(5)}),
        ),
        EventDraft::new(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            json!({"bot": approval_a, "token_hash": public_link_token(6)}),
        ),
        EventDraft::new(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            json!({"bot": approval_b, "token_hash": public_link_token(8)}),
        ),
    ]);

    let mut lifecycle = run_start(parent_run, group, bot, root, owner);
    lifecycle.extend([
        EventDraft::new(
            EventKind::StandingWorkFired,
            Author::Bot(bot),
            json!({
                "work":work,
                "scheduled_at":Timestamp::from_microseconds(1_700_000_900_000_000).unwrap(),
                "outcome":{"kind":"started","run":parent_run},
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run":child_run,"chat":group,"bot":bot,"command":Id::new(),
                "message":root,"origin":"subagent","subagent":subagent,
                "subagent_title":"Research","subagent_parent":parent_run,
                "input":"delegated input",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run":child_run,"chat":group,"bot":bot,"command":Id::new(),
                "message":root,"subagent":subagent,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run":child_run,"step":1,"content":"child result","calls":[],"usage":null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run":child_run,"status":"succeeded","usage":null,"reply":null}),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run":parent_run,"step":1,"content":"received","calls":[],
                "consumed_deliveries":[child_run],"usage":null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::SubagentAnswered,
            Author::Bot(bot),
            json!({
                "run":parent_run,"step":1,"call":"call-subagent","answer":"child result",
            }),
        )
        .acting(owner),
    ]);

    let finished_screenshot = Id::new();
    let unfinished_screenshot = Id::new();
    let mut screenshots = run_start(screenshot_run, chat, bot, root, owner);
    screenshots.extend([
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run":screenshot_run,"step":1,"action":finished_screenshot,
                "tool":"screenshot","arguments":{},
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(bot),
            json!({
                "run":screenshot_run,"step":1,"action":finished_screenshot,
                "tool":"screenshot","status":"succeeded","output":"",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run":screenshot_run,"step":1,"action":unfinished_screenshot,
                "tool":"screenshot","arguments":{},
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run":screenshot_run,"status":"succeeded","usage":null,"reply":null}),
        )
        .acting(owner),
    ]);

    let mut legacy = vec![
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run":legacy_run,"chat":group,"bot":bot,"command":Id::new(),
                "message":root,"origin":"subagent",
            }),
        )
        .acting(owner),
    ];
    legacy.extend(
        run_start(legacy_run, group, bot, root, owner)
            .into_iter()
            .skip(1),
    );
    legacy.push(
        EventDraft::new(
            EventKind::RunWaiting,
            Author::Bot(bot),
            json!({"run":legacy_run,"reason":"control"}),
        )
        .acting(owner),
    );

    let mut approvals = Vec::new();
    for (approval_bot, approval_computer) in [
        (approval_a, approval_a_computer),
        (approval_b, approval_b_computer),
        (approval_a, approval_a_computer),
        (approval_b, approval_b_computer),
        (approval_c, approval_c_computer),
    ] {
        approvals.extend(approval_run(
            approval_bot,
            approval_computer,
            group,
            root,
            owner,
        ));
    }

    let request = Id::new();
    let vault_replacement = vec![
        EventDraft::new(
            EventKind::VaultRequested,
            Author::Bot(bot),
            json!({
                "request":request,"run":parent_run,"chat":group,"bot":bot,
                "acting":owner,"step":1,"index":0,"call":"call-vault",
                "kind":"secret","name":"vault-1","label":"Vault 1",
                "purpose":"used by a Bot","replace":vault[1],
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::VaultSaved,
            Author::User(owner),
            json!({
                "entry":replacement_vault,"owner":owner,"kind":"secret",
                "name":"vault-1","label":"Vault 1 replacement","hint":"used by a Bot",
                "bots":"all","request":request,"replaced":vault[1],
            }),
        )
        .acting(owner),
    ];

    // Two Runs the cascades remove across a batch boundary: one in the
    // removed User's own Chat and one in a Group whose Bot is deleted. Both
    // are active here, so the scoped delete has an active_run entity and
    // tuple children to remove.
    let member_command = Id::new();
    let cascade_command = Id::new();
    let removal = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({"message":member_message,"chat":member_chat,"text":"Private run"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run":member_run,"chat":member_chat,"bot":bot,
                "command":member_command,"message":member_message,
            }),
        )
        .acting(member),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run":member_run,"chat":member_chat,"bot":bot,
                "command":member_command,"message":member_message,
            }),
        )
        .acting(member),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({"run":member_run,"step":1,"tool_calls":1}),
        )
        .acting(member),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run":member_run,"step":1,"action":member_action,
                "tool":"screenshot","arguments":{},
            }),
        )
        .acting(member),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(approval_a),
            json!({
                "run":cascade_run,"chat":group,"bot":approval_a,
                "command":cascade_command,"message":root,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(approval_a),
            json!({
                "run":cascade_run,"chat":group,"bot":approval_a,
                "command":cascade_command,"message":root,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(approval_a),
            json!({"run":cascade_run,"step":1,"tool_calls":1}),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(approval_a),
            json!({
                "run":cascade_run,"step":1,"action":cascade_action,
                "tool":"screenshot","arguments":{},
            }),
        )
        .acting(owner),
        // A legacy RunStarted whose Bot differs from its Chat's Bot. Bot
        // deletion removes it because the Chat is the deleted Bot's, not
        // because of the Run's Bot id.
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat":foreign_chat,"owner":owner,"bot":approval_a}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":foreign_message,"chat":foreign_chat,"text":"Foreign run"}),
        ),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run":foreign_run,"chat":foreign_chat,"bot":bot,
                "command":foreign_command,"message":foreign_message,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({"run":foreign_run,"step":1,"tool_calls":1}),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run":foreign_run,"step":1,"action":foreign_action,
                "tool":"screenshot","arguments":{},
            }),
        )
        .acting(owner),
    ];

    let mut cascades = vec![
        EventDraft::new(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            json!({"bot": bot, "token_hash": public_link_token(7)}),
        ),
        EventDraft::new(
            EventKind::BotTemplateLinkRevoked,
            Author::User(owner),
            json!({"bot": approval_b}),
        ),
        // The archive Page's owner revokes its current link; the transfer
        // Page's owner replaces its link and then revokes the token an earlier
        // enable already retired, which leaves the new link alone. The delete
        // Page keeps its link until `PageDeleted` cascades it away.
        EventDraft::new(
            EventKind::PagePublicLinkRevoked,
            Author::User(owner),
            json!({"page":archive_page,"token_hash":public_link_token(3)}),
        ),
        EventDraft::new(
            EventKind::PagePublicLinkEnabled,
            Author::User(member),
            json!({"page":transfer_page,"token_hash":public_link_token(4)}),
        ),
        EventDraft::new(
            EventKind::PagePublicLinkRevoked,
            Author::User(member),
            json!({"page":transfer_page,"token_hash":public_link_token(2)}),
        ),
        EventDraft::new(
            EventKind::PageArchived,
            Author::User(member),
            json!({"page":archive_page,"bot":archivist_bot,"archived_by":member}),
        ),
        EventDraft::new(
            EventKind::PageAccessChanged,
            Author::User(member),
            json!({
                "page":transfer_page,
                "previous":{"kind":"owner_only"},"access":{"kind":"space"},
            }),
        ),
        EventDraft::new(
            EventKind::PageTransferred,
            Author::User(member),
            json!({
                "page":transfer_page,"from":member,"to":owner,"access":{"kind":"space"},
            }),
        ),
        EventDraft::new(
            EventKind::BotDeleted,
            Author::User(member),
            json!({"bot":archivist_bot,"deleted_by":member,"groups":[]}),
        ),
        // The Bot cannot be deleted while its Run is active, so the delete
        // ends it here. The Run tombstone never reaches a per-ID mutation:
        // the scoped delete below removes the rows it wrote while active.
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(approval_a),
            json!({
                "run":cascade_run,"status":"cancelled","usage":null,"reply":null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            json!({"bot":approval_a,"deleted_by":owner,"groups":[group]}),
        ),
        EventDraft::new(
            EventKind::MemoryRemoved,
            Author::Bot(bot),
            json!({"memory":memory}),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::PageDeleted,
            Author::User(owner),
            json!({"page":delete_page,"access":{"kind":"owner_only"}}),
        ),
        EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(owner),
            json!({"task":task,"tags":["late"]}),
        ),
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task":task,"state":"claimed","run":parent_run,"bot":bot,"by":owner,
            }),
        ),
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({"task":task,"state":"completed","by":owner}),
        ),
        EventDraft::new(
            EventKind::GroupDeleted,
            Author::User(owner),
            json!({
                "group":deleted_group,"deleted_by":owner,"members":[owner],"was_public":false,
            }),
        ),
        EventDraft::new(
            EventKind::UserRemoved,
            Author::User(member),
            json!({"user":member,"owner":owner}),
        ),
    ];
    cascades.extend(approval_run(
        approval_c,
        approval_c_computer,
        group,
        root,
        owner,
    ));

    (
        vec![
            setup,
            lifecycle,
            screenshots,
            legacy,
            approvals,
            vault_replacement,
            removal,
            cascades,
        ],
        ids,
    )
}

async fn append_parity_corpus(projected: &ProjectedStore) -> ParityIds {
    let (batches, ids) = parity_corpus();
    for (index, drafts) in batches.into_iter().enumerate() {
        for (draft_index, draft) in drafts.iter().enumerate() {
            draft.validate().unwrap_or_else(|error| {
                panic!(
                    "batch {index} draft {draft_index} {:?} by {:?} acting {:?}: {error}",
                    draft.kind, draft.author, draft.acting
                )
            });
        }
        projected
            .append(AppendRequest::new(
                Id::new(),
                format!("parity:{index}"),
                drafts,
            ))
            .await
            .unwrap_or_else(|error| panic!("parity batch {index} failed: {error}"));
    }
    ids
}

#[tokio::test]
async fn sqlite_standalone_board_canvas_and_deletion_replay_the_hot_snapshot() {
    let (directory, _home, record, projected) = sqlite_fixture().await;
    let (owner, member, board) = (Id::new(), Id::new(), Id::new());
    let author = Author::User(owner);
    let mut members = [owner, member];
    members.sort_unstable();
    let create = vec![
        joined(owner, "Owner"),
        joined(member, "Member"),
        EventDraft::new(
            EventKind::BoardCreated,
            author,
            json!({
                "board": board, "owner": owner, "name": "Team", "standalone": true,
                "claimants": [], "tags": [],
            }),
        ),
        EventDraft::new(
            EventKind::BoardGrantSet,
            author,
            json!({
                "board": board, "principal": {"kind": "user", "id": member}, "role": "post",
            }),
        ),
        EventDraft::new(
            EventKind::NotificationMuted,
            author,
            json!({
                "scope": {"kind": "board", "board": board}, "user": owner, "muted": true,
            }),
        ),
        EventDraft::new(
            EventKind::BoardCanvasSaved,
            author,
            json!({"board": board, "revision": 1, "content": "Initial"}),
        ),
    ];
    projected
        .append(AppendRequest::new(Id::new(), "create".to_owned(), create))
        .await
        .unwrap();
    let content = "Canvas text stored on the standalone Board";
    let library_file = Id::new();
    let save = vec![
        EventDraft::new(
            EventKind::BoardCanvasSaved,
            author,
            json!({"board": board, "revision": 2, "content": content}),
        ),
        EventDraft::new(
            EventKind::FileAdded,
            author,
            json!({
                "file": library_file,
                "chat": board,
                "name": "brief.md",
                "media_type": "text/markdown",
                "size": 16,
                "sha256": "a".repeat(64),
            }),
        ),
    ];
    projected
        .append(AppendRequest::new(Id::new(), "save".to_owned(), save))
        .await
        .unwrap();
    let canvas = projected.shared_state().read().unwrap().boards[&board]
        .canvas
        .clone()
        .unwrap();
    assert_eq!(canvas.content, content);
    let pool = sqlite_pool(&directory).await;
    let saved = sqlite_dump(&pool).await;
    drop(projected);
    record.rebuild_projections().await.unwrap();
    assert_eq!(saved, sqlite_dump(&pool).await);
    let metadata = record.projection_metadata().await.unwrap();
    let board_row = metadata
        .hot_projections
        .as_ref()
        .unwrap()
        .boards
        .iter()
        .find(|row| row.board_id == board.to_string())
        .unwrap();
    assert!(board_row.canvas_json.as_deref().unwrap().contains(content));
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let view = &state.boards[&board];
        assert_eq!(view.canvas.as_ref(), Some(&canvas));
    }
    // Cold-open deletion of a Board Library File must cold-read the File, remove
    // its projection rows, and match a full rebuild.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "delete-file".to_owned(),
            vec![EventDraft::new(
                EventKind::FileDeleted,
                author,
                json!({"file": library_file, "chat": board}),
            )],
        ))
        .await
        .unwrap();
    assert!(
        record
            .reader()
            .file_by_id(library_file)
            .await
            .unwrap()
            .is_none()
    );
    let after_file_delete = sqlite_dump(&pool).await;
    drop(projected);
    record.rebuild_projections().await.unwrap();
    assert_eq!(after_file_delete, sqlite_dump(&pool).await);
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let delete = EventDraft::new(
        EventKind::BoardDeleted,
        author,
        json!({
            "board": board, "owner": owner, "members": members, "was_public": false,
        }),
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "delete".to_owned(),
            vec![delete],
        ))
        .await
        .unwrap();
    assert!(
        !projected
            .shared_state()
            .read()
            .unwrap()
            .boards
            .contains_key(&board)
    );
    let incremental = sqlite_dump(&pool).await;
    drop(projected);
    record.rebuild_projections().await.unwrap();
    assert_eq!(incremental, sqlite_dump(&pool).await);
    let reopened = ProjectedStore::open(record).await.unwrap();
    let shared = reopened.shared_state();
    let state = shared.read().unwrap();
    assert!(!state.boards.contains_key(&board));
    assert!(!state.muted(owner, neha::record::NotificationScope::Board { board }));
}

#[tokio::test]
async fn sqlite_standalone_board_deletion_cascades_tasks_and_waits_and_hydrates_failed_and_tombstones()
 {
    let (directory, _home, record, projected) = sqlite_fixture().await;
    let (owner, computer, bot, chat, board, surviving_board, root, task, run, page) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let (
        approval,
        action,
        question,
        vault_req,
        surviving_root,
        surviving_run,
        doomed_computer,
        doomed_bot,
        doomed_chat,
    ) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let author = Author::User(owner);
    let setup = projected
        .append(AppendRequest::new(
            Id::new(),
            "board-cascade-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    author,
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    author,
                    json!({
                        "computer": computer, "owner": owner, "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    author,
                    json!({
                        "computer": doomed_computer, "owner": owner, "kind": "hosted",
                        "workspace": "/tmp/workspace-doomed",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    author,
                    json!({
                        "bot": bot, "owner": owner, "name": "Scout",
                        "computer": computer, "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    author,
                    json!({
                        "bot": doomed_bot, "owner": owner, "name": "TempBot",
                        "computer": doomed_computer, "chat": doomed_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardCreated,
                    author,
                    json!({
                        "board": board, "owner": owner, "name": "Temp",
                        "standalone": true, "claimants": [bot], "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    author,
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardCreated,
                    author,
                    json!({
                        "board": surviving_board, "owner": owner, "name": "Keep",
                        "standalone": true, "claimants": [bot], "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    author,
                    json!({
                        "board": surviving_board,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    author,
                    json!({
                        "board": surviving_board,
                        "principal": {"kind": "bot", "id": doomed_bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    author,
                    json!({"message": root, "chat": board, "text": "task root"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    author,
                    json!({
                        "task": task, "group": board, "root_message": root,
                        "owner": owner, "state": "ready", "tags": [], "needs": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run, "chat": board, "bot": bot,
                        "command": run, "message": root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run, "chat": board, "bot": bot,
                        "command": run, "message": root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval, "run": run, "bot": bot,
                        "computer": computer, "chat": board, "acting": owner, "action": action,
                        "index": 0, "step": 1, "call": "c1", "tool": "shell",
                        "arguments": {"command": "ls"}, "summary": "ls", "reason": "rule",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    author,
                    json!({
                        "approval": approval, "run": run,
                        "allow": true, "lasting": false, "user": owner,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": question, "chat": board, "reply_to": root,
                        "text": "Continue?", "run": run,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Continue?"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": question, "message": question, "run": run,
                        "chat": board, "bot": bot, "acting": owner, "step": 1, "index": 0,
                        "call": "q1", "input": {"text": "Continue?"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    author,
                    json!({
                        "question": question, "run": run, "user": owner,
                        "message": null, "decision": {"kind": "skipped"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": vault_req, "run": run, "chat": board, "bot": bot,
                        "acting": owner, "step": 1, "index": 0, "call": "v1",
                        "kind": "secret", "name": "api-key", "label": "API Key",
                        "purpose": "used by Board Bot",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultDeclined,
                    author,
                    json!({"request": vault_req, "run": run, "user": owner}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page, "owner": owner, "bot": bot,
                        "source_chat": board, "title": "Board Report",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded", "tainted": false}),
                )
                .acting(owner),
                // On surviving_board, record a failed Run and later delete a Bot
                // to verify BoardDto hydrates both `failed` and `deleted_bots`.
                EventDraft::new(
                    EventKind::MessageAdded,
                    author,
                    json!({"message": surviving_root, "chat": surviving_board, "text": "go"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": surviving_run, "chat": surviving_board, "bot": bot,
                        "command": surviving_run, "message": surviving_root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": surviving_run, "chat": surviving_board, "bot": bot,
                        "command": surviving_run, "message": surviving_root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": surviving_run, "status": "failed", "tainted": false}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let root_seq = setup
        .events
        .iter()
        .find(|event| {
            event.kind == EventKind::MessageAdded
                && event.data.get("message").and_then(|value| value.as_str())
                    == Some(&root.to_string())
        })
        .expect("root message event")
        .seq;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "board-cascade-compact".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    json!({
                        "chat": board, "thread": root, "bot": bot,
                        "up_to_seq": root_seq, "summary": "done",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    // Restart so decided approvals, closed questions, and compactions are Cold
    // (absent from Hot) before BoardDeleted commits.
    drop(projected);
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        assert!(
            state
                .chat_runs
                .get(&surviving_board)
                .is_some_and(|runs| runs.failed),
            "hydration must restore chat_runs.failed for standalone Boards"
        );
    }

    projected
        .append(AppendRequest::new(
            Id::new(),
            "board-cascade-delete".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::BoardDeleted,
                    author,
                    json!({
                        "board": board, "owner": owner, "members": [owner], "was_public": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantRevoked,
                    author,
                    json!({
                        "board": surviving_board,
                        "principal": {"kind": "bot", "id": doomed_bot},
                    }),
                ),
                EventDraft::new(
                    EventKind::BotDeleted,
                    author,
                    json!({"bot": doomed_bot, "deleted_by": owner, "groups": [surviving_board]}),
                ),
            ],
        ))
        .await
        .unwrap();

    let pool = sqlite_pool(&directory).await;
    for (table, sql) in [
        ("tasks", "SELECT COUNT(*) FROM tasks WHERE group_id = ?"),
        (
            "approvals",
            "SELECT COUNT(*) FROM approvals WHERE chat_id = ?",
        ),
        (
            "questions",
            "SELECT COUNT(*) FROM questions WHERE chat_id = ?",
        ),
        (
            "compactions",
            "SELECT COUNT(*) FROM compactions WHERE chat_id = ?",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .bind(board.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "{table} must be cleared on BoardDeleted");
    }
    let pages_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE page_id = ?")
        .bind(page.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        pages_left, 1,
        "PageAccess::Board Pages survive BoardDeleted"
    );

    let incremental = sqlite_dump(&pool).await;
    drop(projected);
    record.rebuild_projections().await.unwrap();
    assert_eq!(incremental, sqlite_dump(&pool).await);

    let reopened = ProjectedStore::open(record).await.unwrap();
    {
        let shared = reopened.shared_state();
        let state = shared.read().unwrap();
        assert!(
            state
                .chat_runs
                .get(&surviving_board)
                .is_some_and(|runs| runs.failed),
            "standalone Board chat_runs.failed survives rebuild + hydrate"
        );
        assert_eq!(
            state.boards[&surviving_board].deleted_bots,
            vec![neha_record::state::BotTombstone {
                bot: doomed_bot,
                name: "TempBot".to_owned(),
            }],
            "BotDeleted records a tombstone on affected standalone Boards"
        );
    }
    assert!(reopened.reader().task_by_id(task).await.unwrap().is_none());
    assert!(reopened.reader().page_by_id(page).await.unwrap().is_some());
}

#[tokio::test]
async fn sqlite_incremental_projection_rows_match_full_rebuild_for_complex_corpus() {
    let (directory, _home, record, projected) = sqlite_fixture().await;
    let ids = append_parity_corpus(&projected).await;
    let pool = sqlite_pool(&directory).await;
    let incremental = sqlite_dump(&pool).await;
    drop(projected);
    record.rebuild_projections().await.unwrap();
    let rebuilt = sqlite_dump(&pool).await;
    let differing = incremental
        .iter()
        .filter(|(table, rows)| rebuilt.get(*table) != Some(*rows))
        .map(|(table, _)| table.as_str())
        .collect::<Vec<_>>();
    if !differing.is_empty() {
        let first = differing[0];
        let left = &incremental[first];
        let right = &rebuilt[first];
        let only_left = left
            .iter()
            .filter(|row| !right.contains(row))
            .collect::<Vec<_>>();
        let only_right = right
            .iter()
            .filter(|row| !left.contains(row))
            .collect::<Vec<_>>();
        panic!(
            "SQLite parity differs in {differing:?} (showing {first}); only incremental: {only_left:#?}; only rebuild: {only_right:#?}"
        );
    }

    let vault_rows =
        sqlx::query_as::<_, (String, i64)>("SELECT entry_id, ordinal FROM vault_entries")
            .fetch_all(&pool)
            .await
            .unwrap();
    let ordinals = vault_rows
        .into_iter()
        .map(|(id, ordinal)| (id, ordinal as u64))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        ordinals,
        BTreeMap::from([
            (ids.vault[0].to_string(), 0),
            (ids.vault[2].to_string(), 1),
            (ids.replacement_vault.to_string(), 2),
        ])
    );

    let screenshot_generations: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT screenshot_generation FROM run_actions WHERE run_id = ?")
            .bind(ids.screenshot_run.to_string())
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        !screenshot_generations.is_empty(),
        "finished screenshot run keeps its run_actions rows"
    );
    assert!(
        screenshot_generations.iter().all(Option::is_none),
        "RunFinished must clear run_actions.screenshot_generation: {screenshot_generations:?}"
    );

    let cards = sqlx::query_scalar::<_, String>("SELECT card_json FROM approvals")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        cards.len(),
        4,
        "BotDeleted must remove the deleted Bot's cards"
    );
    for card in cards {
        let value: serde_json::Value = serde_json::from_str(&card).unwrap();
        assert!(value.get("ordinal").is_none());
    }
    pool.close().await;
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

#[tokio::test]
async fn sqlite_run_scope_cascades_match_a_rebuild_and_leave_no_orphans() {
    let (directory, _home, record, projected) = sqlite_fixture().await;
    let ids = append_parity_corpus(&projected).await;
    let pool = sqlite_pool(&directory).await;
    for run in [ids.cascade_run, ids.member_run, ids.foreign_run] {
        let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(runs, 0, "a scoped cascade leaves no run row");
        let actions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_actions WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(actions, 0, "a scoped cascade leaves no action row");
        let active_runs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM active_runs WHERE run_id = ?")
                .bind(run.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(active_runs, 0, "a scoped cascade leaves no active_runs row");
        let active_entries: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM active_run_entries WHERE run_id = ?")
                .bind(run.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            active_entries, 0,
            "a scoped cascade leaves no active_run_entries row"
        );
    }
    let orphan_actions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM run_actions a \
         WHERE NOT EXISTS (SELECT 1 FROM runs r WHERE r.run_id = a.run_id)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(orphan_actions, 0, "an action outlived its run");
    assert_public_links_follow_their_events(&pool, &ids).await;
    assert_bot_template_links_follow_their_events(&pool, &ids).await;
    let status: String =
        sqlx::query_scalar("SELECT last_run_status FROM threads WHERE thread_id = ?")
            .bind(ids.root.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        status, "waiting",
        "a removed Run must not hold the Thread's last status"
    );
    let incremental = sqlite_dump(&pool).await;
    drop(projected);
    record.rebuild_projections().await.unwrap();
    let rebuilt = sqlite_dump(&pool).await;
    assert_eq!(
        incremental, rebuilt,
        "a scoped cascade rebuilds to the same rows"
    );
    pool.close().await;
}

/// The `page_public_links` rows the corpus leaves: the deleted and revoked
/// Pages hold no link, the Page whose late revoke named a replaced token keeps
/// its current link, and no link outlives its Page.
async fn assert_public_links_follow_their_events(pool: &sqlx::SqlitePool, ids: &ParityIds) {
    let links: Vec<(String, String)> =
        sqlx::query_as("SELECT page_id, token_hash FROM page_public_links ORDER BY page_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        links,
        vec![(ids.public_link_pages[1].to_string(), public_link_token(4))],
        "only the transfer Page keeps a link, the one its latest enable named"
    );
    let orphans: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM page_public_links l \
         WHERE NOT EXISTS (SELECT 1 FROM pages p WHERE p.page_id = l.page_id)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(orphans, 0, "a public link outlived its Page");
}

/// The `bot_template_links` rows the corpus leaves: the updated Bot keeps its
/// active link, the revoked Bot keeps its tombstone, and the deleted Bot's row
/// is gone.
async fn assert_bot_template_links_follow_their_events(pool: &sqlx::SqlitePool, ids: &ParityIds) {
    let links: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT bot_id, token_hash, revoked_at IS NOT NULL \
         FROM bot_template_links ORDER BY bot_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut expected = vec![
        (
            ids.template_link_bot.to_string(),
            Some(public_link_token(7)),
            0,
        ),
        (ids.template_link_tombstone_bot.to_string(), None, 1),
    ];
    expected.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(links, expected);
    assert!(
        !links
            .iter()
            .any(|(bot, _, _)| bot == &ids.template_link_deleted_bot.to_string()),
        "the deleted Bot's template link row is gone"
    );
    let orphans: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM bot_template_links l \
         WHERE NOT EXISTS (SELECT 1 FROM bots b WHERE b.bot_id = l.bot_id)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(orphans, 0, "a template link outlived its Bot");
}

#[tokio::test]
async fn sqlite_manifest_one_upgrade_rebuilds_subagent_projection_and_answers() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let ids = append_parity_corpus(&projected).await;
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    sqlx::query("UPDATE meta SET value = '1' WHERE key = 'hot_state_manifest_version'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE runs SET subagent = NULL, subagent_title = NULL, \
         subagent_parent = NULL, input = NULL, result = NULL, delivered = 0 \
         WHERE run_id = ?",
    )
    .bind(ids.child_run.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM active_run_entries WHERE entry_kind = 'answer'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let pool = sqlite_pool(&directory).await;
    assert_eq!(
        marker(&pool, "hot_state_manifest_version").await.as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    let child: SqliteSubagentRunRow = sqlx::query_as(
        "SELECT subagent, subagent_title, subagent_parent, input, result, delivered \
             FROM runs WHERE run_id = ?",
    )
    .bind(ids.child_run.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(child.0.as_deref(), Some(ids.subagent.to_string().as_str()));
    assert_eq!(child.1.as_deref(), Some("Research"));
    assert_eq!(
        child.2.as_deref(),
        Some(ids.parent_run.to_string().as_str())
    );
    assert_eq!(child.3.as_deref(), Some("delegated input"));
    assert_eq!(child.4.as_deref(), Some("child result"));
    assert_eq!(child.5, 1, "the parent consumed the delivered child");
    let answer_key = crate::projection::ActiveRunEntryRow::answer_key(1, "call-subagent");
    let answer: String = sqlx::query_scalar(
        "SELECT data_json FROM active_run_entries \
         WHERE run_id = ? AND entry_kind = 'answer' AND entry_key = ?",
    )
    .bind(ids.parent_run.to_string())
    .bind(answer_key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(answer.contains("\"kind\":\"subagent\""));
    assert!(answer.contains("child result"));
    pool.close().await;
    close_sqlite(record, projected).await;
}

fn file_corpus() -> (Id, Id, Vec<EventDraft>) {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let file = Id::new();
    let drafts = vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/recovery"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot":bot,"owner":owner,"name":"Recovery","computer":computer,"chat":chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat":chat,"owner":owner,"bot":bot}),
        ),
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            json!({"file":file,"chat":chat,"name":"report.csv","media_type":"text/csv","size":1,"sha256":"a".repeat(64)}),
        ),
    ];
    (chat, file, drafts)
}

#[tokio::test]
async fn sqlite_manifest_two_rebuilds_both_file_projections() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let (chat, file, drafts) = file_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:file-manifest-two".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    // A version 2 writer signed this cursor before the File-scope table
    // existed, so neither File projection can be trusted. Corrupt both tables
    // so only a real seq0 replay can restore them.
    sqlx::query("UPDATE meta SET value = '2' WHERE key = 'hot_state_manifest_version'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM files")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE file_scopes SET name = 'corrupt', sha256 = 'corrupt'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert!(
        projected
            .reader()
            .files_in_scope(chat, vec![file])
            .await
            .unwrap()
            .contains_key(&file)
    );
    let pool = sqlite_pool(&directory).await;
    assert_eq!(
        marker(&pool, "hot_state_manifest_version").await.as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    let scoped: (String, String) = sqlx::query_as("SELECT name, sha256 FROM file_scopes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        scoped.0, "report.csv",
        "the rebuild must replay the File scope"
    );
    assert_eq!(scoped.1, "a".repeat(64));
    let download: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(download, 1, "the rebuild must recreate the download row");
    pool.close().await;
    close_sqlite(record, projected).await;
}

/// A v18 hot state rebuilt by the current writer tolerates historical
/// `cli_bridges` fields on `BotUpdated` events, and the old writer cannot
/// append the marker back without rebuilding.
#[tokio::test]
async fn sqlite_manifest_eighteen_rebuild_replays_historical_cli_bridges() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let drafts = vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer":computer,"owner":owner,"kind":"local","workspace":"/tmp/bridge"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
        ),
        EventDraft::new(
            EventKind::BotUpdated,
            Author::User(owner),
            json!({"bot":bot,"cli_bridges":["codex"],"grants":["/tmp/shared"]}),
        ),
    ];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:manifest-eighteen-bridge".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let last = record.last_seq().await.unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    sqlx::query("UPDATE meta SET value = '18' WHERE key = 'hot_state_manifest_version'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    // An old writer meeting the newer marker is refused before it can append.
    let record = Arc::new(Store::open(&home).await.unwrap());
    record.enforce_projection_marker_guard_for_test();
    let refused = record
        .append_planned(
            AppendRequest::new(
                Id::new(),
                "recovery:old-bridge-writer".to_owned(),
                vec![joined(Id::new(), "Late")],
            ),
            Box::new(|_, _, _| panic!("the manifest gate must refuse before planning")),
        )
        .await;
    assert!(
        matches!(refused, Err(StoreError::Closed)),
        "the v18 writer was not refused"
    );
    let pool = sqlite_pool(&directory).await;
    assert_eq!(
        marker(&pool, "hot_state_manifest_version").await.as_deref(),
        Some("18"),
        "a refused append must not re-sign the newer manifest"
    );
    assert_eq!(
        marker(&pool, "projection_seq").await,
        Some(last.as_i64().to_string())
    );
    pool.close().await;

    // The current writer rebuilds from seq0 and tolerates the historical field.
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let grants = {
        let state = projected.shared_state();
        let state = state.read().unwrap();
        state
            .bots
            .get(&bot)
            .expect("the bot rebuilt")
            .computer_access
            .get(&computer)
            .expect("the bot keeps its per-Computer access")
            .grants
            .clone()
    };
    assert_eq!(grants, vec!["/tmp/shared".to_owned()]);
    let pool = sqlite_pool(&directory).await;
    assert_eq!(
        marker(&pool, "hot_state_manifest_version").await.as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    pool.close().await;
    // The rebuilt writer continues on the new manifest.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:after-bridge-rebuild".to_owned(),
            vec![joined(Id::new(), "After")],
        ))
        .await
        .expect("the rebuilt writer appends");
    close_sqlite(record, projected).await;
}

#[tokio::test]
async fn sqlite_missing_core_projection_table_refuses_open_and_cannot_sign() {
    for table in ["questions", "file_scopes"] {
        let (directory, home, record, projected) = sqlite_fixture().await;
        close_sqlite(record, projected).await;
        let pool = sqlite_pool(&directory).await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&pool)
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        let error = crate::store::sqlite::SqliteStore::read_projection_metadata(&mut connection)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(table), "{table}: {error}");
        drop(connection);

        // The empty Space must not be certified Fresh over a missing baseline
        // table such as file_scopes, so no serve and no manifest signature is
        // possible.
        let record = Arc::new(Store::open(&home).await.unwrap());
        let error = match ProjectedStore::open(record.clone()).await {
            Ok(_) => panic!("a missing {table} projection table was served"),
            Err(error) => error,
        };
        assert!(error.to_string().contains(table), "{table}: {error}");
        let markers: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM meta WHERE key = 'projection_seq'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(markers, 0, "a refused open must not sign a manifest");
        pool.close().await;
        Arc::try_unwrap(record)
            .ok()
            .expect("the refused record is no longer shared")
            .close()
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn sqlite_missing_auxiliary_table_refuses_open_and_cannot_sign() {
    for table in ["digest_watermarks", "user_locales"] {
        let (directory, home, record, projected) = sqlite_fixture().await;
        projected
            .append(AppendRequest::new(
                Id::new(),
                format!("recovery:auxiliary:{table}"),
                vec![joined(Id::new(), "Owner")],
            ))
            .await
            .unwrap();
        let pool = sqlite_pool(&directory).await;
        let before_projection_seq = marker(&pool, "projection_seq").await;
        let before_manifest = marker(&pool, "hot_state_manifest_version").await;
        assert!(
            before_projection_seq.is_some() && before_manifest.is_some(),
            "the fixture append must have signed its markers"
        );
        drop(projected);

        // Drop the auxiliary table while the record is open. Metadata reads and
        // ProjectedStore::open must refuse the schema instead of rebuilding or
        // accepting Trusted/Fresh.
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&pool)
            .await
            .unwrap();
        let error = record.projection_metadata().await.unwrap_err();
        assert!(error.to_string().contains(table), "{table}: {error}");
        let error = match ProjectedStore::open(record.clone()).await {
            Ok(_) => panic!("a missing auxiliary {table} table was served"),
            Err(error) => error,
        };
        assert!(error.to_string().contains(table), "{table}: {error}");
        assert_eq!(
            marker(&pool, "projection_seq").await,
            before_projection_seq,
            "{table}: a refused open must not advance the projection cursor"
        );
        assert_eq!(
            marker(&pool, "hot_state_manifest_version").await,
            before_manifest,
            "{table}: a refused open must not sign a new manifest"
        );

        let mut connection = pool.acquire().await.unwrap();
        let error = crate::store::sqlite::SqliteStore::read_projection_metadata(&mut connection)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(table), "{table}: {error}");
        drop(connection);
        Arc::try_unwrap(record)
            .ok()
            .expect("the refused record is no longer shared")
            .close()
            .await
            .unwrap();

        // A fresh Store::open runs migrate on the current schema and refuses
        // the same missing auxiliary object.
        let error = match Store::open(&home).await {
            Ok(_) => panic!("Store::open accepted a current schema missing {table}"),
            Err(error) => error,
        };
        assert!(error.to_string().contains(table), "{table}: {error}");
        assert_eq!(
            marker(&pool, "projection_seq").await,
            before_projection_seq,
            "{table}: a refused fresh open must not advance the projection cursor"
        );
        assert_eq!(
            marker(&pool, "hot_state_manifest_version").await,
            before_manifest,
            "{table}: a refused fresh open must not sign a new manifest"
        );
        pool.close().await;
    }
}

#[tokio::test]
async fn sqlite_old_writer_manifest_two_cannot_be_resigned_without_rebuild() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let (_chat, _file, drafts) = file_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:old-writer".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let last = record.last_seq().await.unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    sqlx::query("UPDATE meta SET value = '2' WHERE key = 'hot_state_manifest_version'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    record.enforce_projection_marker_guard_for_test();
    let refused = record
        .append_planned(
            AppendRequest::new(
                Id::new(),
                "recovery:must-not-resign".to_owned(),
                vec![joined(Id::new(), "Late")],
            ),
            Box::new(|_, _, _| panic!("the manifest gate must refuse before planning")),
        )
        .await;
    assert!(
        matches!(refused, Err(StoreError::Closed)),
        "the append was not refused"
    );
    let pool = sqlite_pool(&directory).await;
    assert_eq!(
        marker(&pool, "hot_state_manifest_version").await.as_deref(),
        Some("2"),
        "a refused append must not re-sign the newer manifest"
    );
    assert_eq!(
        marker(&pool, "projection_seq").await,
        Some(last.as_i64().to_string())
    );
    pool.close().await;
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
async fn assert_postgres_run_scope_rows_are_gone(pool: &sqlx::PgPool, space: Id, ids: &ParityIds) {
    let mut tx = crate::db::ScopedPgTx::begin_read(pool, space)
        .await
        .unwrap();
    for run in [ids.cascade_run, ids.member_run, ids.foreign_run] {
        let runs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE space_id = $1 AND run_id = $2")
                .bind(*space.as_uuid())
                .bind(run.to_string())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        assert_eq!(runs, 0, "a scoped cascade leaves no run row");
        let actions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM run_actions WHERE space_id = $1 AND run_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(actions, 0, "a scoped cascade leaves no action row");
        let active_runs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM active_runs WHERE space_id = $1 AND run_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(active_runs, 0, "a scoped cascade leaves no active_runs row");
        let active_entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM active_run_entries WHERE space_id = $1 AND run_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(
            active_entries, 0,
            "a scoped cascade leaves no active_run_entries row"
        );
    }
    let orphan_actions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM run_actions a \
         WHERE a.space_id = $1 \
           AND NOT EXISTS (SELECT 1 FROM runs r \
                           WHERE r.space_id = $1 AND r.run_id = a.run_id)",
    )
    .bind(*space.as_uuid())
    .fetch_one(tx.conn_mut())
    .await
    .unwrap();
    assert_eq!(orphan_actions, 0, "an action outlived its run");
    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT page_id, token_hash FROM page_public_links \
         WHERE space_id = $1 ORDER BY page_id",
    )
    .bind(*space.as_uuid())
    .fetch_all(tx.conn_mut())
    .await
    .unwrap();
    assert_eq!(
        links,
        vec![(ids.public_link_pages[1].to_string(), public_link_token(4))],
        "only the transfer Page keeps a public link after the cascades"
    );
    let template_links: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT bot_id, token_hash, revoked_at IS NOT NULL \
         FROM bot_template_links WHERE space_id = $1 ORDER BY bot_id",
    )
    .bind(*space.as_uuid())
    .fetch_all(tx.conn_mut())
    .await
    .unwrap();
    let mut expected_template_links = vec![
        (
            ids.template_link_bot.to_string(),
            Some(public_link_token(7)),
            false,
        ),
        (ids.template_link_tombstone_bot.to_string(), None, true),
    ];
    expected_template_links.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        template_links, expected_template_links,
        "only the updated and revoked Bots keep template link rows after the cascades"
    );
    let status: String = sqlx::query_scalar(
        "SELECT last_run_status FROM threads WHERE space_id = $1 AND thread_id = $2",
    )
    .bind(*space.as_uuid())
    .bind(ids.root.to_string())
    .fetch_one(tx.conn_mut())
    .await
    .unwrap();
    assert_eq!(
        status, "waiting",
        "a removed Run must not hold the Thread's last status"
    );
}

#[cfg(feature = "postgres")]
/// The startup gate is the real lease/manifest/trust path, not a compile-time
/// switch: every build compiles this code. A fresh Space and one repaired by
/// the owner expansion open; a missing additive object refuses and names the
/// expansion, and adding it back lets a rolling restart proceed.
#[tokio::test]
async fn postgres_startup_opens_after_expand_and_refuses_without_the_additive_objects() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    crate::postgres::initialize(&admin).await.unwrap();
    let space = Id::new();

    // A fresh Space opens with the current schema.
    Store::open_postgres((*pool).clone(), space)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();

    // Without an additive schema 63/64 table the runtime admission refuses and
    // names the owner-side expansion, exactly as a Pod without the owner URL
    // sees it. Each table is checked on its own.
    for table in ["p2p_peers", "digest_watermarks"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&admin)
            .await
            .unwrap();
        let error = match Store::open_postgres((*pool).clone(), space).await {
            Ok(_) => panic!("startup accepted a schema without {table}"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{table}: {error}"
        );

        // Expand repairs the schema; a normal rolling restart then opens the
        // Space.
        let mut connection = admin.acquire().await.unwrap();
        crate::postgres::schema::expand_space_in_tx(&mut connection)
            .await
            .unwrap();
        crate::postgres::schema::ensure_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();
        drop(connection);
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO neha_runtime;\n\
         REVOKE UPDATE, DELETE ON {schema}.events FROM neha_runtime"
    )))
    .execute(&admin)
    .await
    .unwrap();
    Store::open_postgres((*pool).clone(), space)
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    pool.close().await;
    admin.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_incremental_projection_rows_match_full_rebuild_for_complex_corpus() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let ids = append_parity_corpus(&projected).await;
    assert_postgres_run_scope_rows_are_gone(&pool, space, &ids).await;
    let incremental = postgres_dump(&pool, space).await;
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    offline_pg_rebuild(&pool, space).await;
    let rebuilt = postgres_dump(&pool, space).await;
    assert_eq!(
        incremental, rebuilt,
        "PostgreSQL incremental rows differ from rebuild"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_multi_chat_file_projections_match_seq0_rebuild() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let (chat, file, drafts) = file_corpus();
    let ids = projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:snapshot-setup".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let owner = match ids.events.first().map(|event| event.author) {
        Some(Author::User(owner)) => owner,
        other => panic!("unexpected corpus author {other:?}"),
    };
    let bot = Id::new();
    let computer = Id::new();
    let second_chat = Id::new();

    // Moving the same File ID into a second Conversation ensures both File
    // projections match a seq0 rebuild.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:snapshot-tail".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/tail"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot":bot,"owner":owner,"name":"Tail","computer":computer,"chat":second_chat}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat":second_chat,"owner":owner,"bot":bot}),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({"file":file,"chat":second_chat,"name":"tail.csv","media_type":"text/csv","size":2,"sha256":"b".repeat(64)}),
                ),
            ],
        ))
        .await
        .unwrap();

    let incremental = postgres_dump(&pool, space).await;
    let incremental_state = projected.shared_state().read().unwrap().clone();
    drop(projected);
    let (rebuilt_state, rebuilt_seq) = offline_pg_rebuild(&pool, space).await;
    let rebuilt = postgres_dump(&pool, space).await;
    assert_eq!(
        incremental, rebuilt,
        "incremental multi-chat File projection rows differ from the seq0 rebuild"
    );
    let (snapshot_state, snapshot_seq) = crate::store::postgres::load_projection(&pool, space)
        .await
        .unwrap();
    assert_eq!(snapshot_seq, rebuilt_seq);
    let _ = (&incremental_state, &rebuilt_state);
    assert!(snapshot_state.file_of(chat, file).is_some());
    assert!(snapshot_state.file_of(second_chat, file).is_some());
    assert!(
        record
            .reader()
            .files_in_scope(chat, vec![file])
            .await
            .unwrap()
            .contains_key(&file)
    );
    assert!(
        record
            .reader()
            .files_in_scope(second_chat, vec![file])
            .await
            .unwrap()
            .contains_key(&file)
    );
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

/// A PostgreSQL v18 hot state refuses runtime seq0 rebuild: the old writer
/// cannot append under the incompatible marker, runtime open fails closed
/// without clearing tables, and once the marker is compatible again the
/// current writer tolerates historical `cli_bridges` fields on `BotUpdated`.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_manifest_eighteen_fails_closed_and_current_writer_tolerates_history() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let drafts = vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer":computer,"owner":owner,"kind":"local","workspace":"/tmp/bridge"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
        ),
        EventDraft::new(
            EventKind::BotUpdated,
            Author::User(owner),
            json!({"bot":bot,"cli_bridges":["codex"],"grants":["/tmp/shared"]}),
        ),
    ];
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-manifest-eighteen-bridge".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let last = record.last_seq().await.unwrap();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    // The raw runtime pool has row-level security: a marker write needs the
    // Space-scoped transaction that sets `neha_current_space_id()`.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = '18' \
             WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    // An old writer meeting the newer marker is refused before it can append.
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    record.enforce_projection_marker_guard_for_test();
    let refused = record
        .append_planned(
            AppendRequest::new(
                Id::new(),
                "recovery:pg-old-bridge-writer".to_owned(),
                vec![joined(Id::new(), "Late")],
            ),
            Box::new(|_, _, _| panic!("the manifest gate must refuse before planning")),
        )
        .await;
    assert!(
        matches!(refused, Err(StoreError::Closed)),
        "the v18 writer was not refused"
    );
    let marker_after_refusal: Option<String> = {
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        sqlx::query_scalar(
            "SELECT value FROM meta              WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*space.as_uuid())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap()
    };
    assert_eq!(marker_after_refusal.as_deref(), Some("18"));
    assert_eq!(record.last_seq().await.unwrap(), last);

    // Runtime open refuses the incompatible manifest instead of rebuilding
    // from seq0, leaving the authoritative rows and marker intact.
    let error = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("PostgreSQL must not rebuild a manifest 18 projection at runtime"),
        Err(error) => error,
    };
    assert!(
        matches!(error, StoreError::Corrupt(ref reason)
            if reason.contains("cannot rebuild projections from seq0 at runtime")
                && reason.contains("hot_state_manifest_version")),
        "unexpected error: {error}"
    );
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some("18")
    );
    assert_eq!(record.last_seq().await.unwrap(), last);

    // Once the marker is compatible again, the current writer tolerates the
    // historical field and writes the frozen manifest on its next append.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = $2 \
             WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*space.as_uuid())
        .bind(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let grants = {
        let state = projected.shared_state();
        let state = state.read().unwrap();
        state
            .bots
            .get(&bot)
            .expect("the bot hydrated")
            .computer_access
            .get(&computer)
            .expect("the bot keeps its per-Computer access")
            .grants
            .clone()
    };
    assert_eq!(grants, vec!["/tmp/shared".to_owned()]);
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-after-bridge-compatible".to_owned(),
            vec![joined(Id::new(), "After")],
        ))
        .await
        .expect("the compatible writer appends");
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_manifest_three_takeover_fails_closed_without_replay() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let first = Id::new();
    let second = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name":"Owner","is_admin":true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/recovery"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot":bot,"owner":owner,"name":"Recovery","computer":computer,"chat":chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat":chat,"owner":owner,"bot":bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":first,"chat":chat,"text":"first"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":second,"chat":chat,"text":"second"}),
        ),
    ];
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-manifest-takeover".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let expected: Vec<(String, String, i64)> = {
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        sqlx::query_as(
            "SELECT message_id, text, seq FROM messages \
             WHERE space_id = $1 ORDER BY seq",
        )
        .bind(*space.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .unwrap()
    };
    assert_eq!(expected.len(), 2);
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();

    // A rollback to the previous writer leaves its manifest 3 marker and
    // drifted projection rows. Runtime open must fail closed instead of
    // replaying from seq0 or clearing the authoritative tables.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = '3' \
             WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query("UPDATE messages SET text = 'corrupt' WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        sqlx::query("DELETE FROM messages WHERE space_id = $1 AND seq = $2")
            .bind(*space.as_uuid())
            .bind(expected[1].2)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO messages \
             (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted) \
             VALUES ($1, 'stale-message', 'stale-chat', '{}', 'stale', 'stale', 1, 1, \
                     '[]', '[]', 0, 0)",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let drifted = postgres_dump(&pool, space).await;
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let error = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("PostgreSQL must not rebuild a manifest 3 projection at runtime"),
        Err(error) => error,
    };
    assert!(
        matches!(error, StoreError::Corrupt(ref reason)
            if reason.contains("cannot rebuild projections from seq0 at runtime")
                && reason.contains("hot_state_manifest_version")),
        "unexpected error: {error}"
    );
    assert!(
        matches!(
            record.rebuild_projections().await,
            Err(StoreError::Corrupt(_))
        ),
        "direct PostgreSQL rebuild must also fail closed"
    );
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some("3")
    );
    assert_eq!(
        postgres_dump(&pool, space).await,
        drifted,
        "a refused open must not clear or rewrite projection rows"
    );
    let events: i64 = {
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        let count = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        count
    };
    assert_eq!(events, 6, "authoritative events stay intact");
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_untrusted_projection_refuses_runtime_rebuild_and_preserves_tables() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-fail-closed-corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = projected.shared_state().read().unwrap().clone();
    let expected_dump = postgres_dump(&pool, space).await;
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();

    for case in [
        "missing_cursor",
        "manifest_31",
        "manifest_missing",
        "manifest_broken",
        "pruned_missing_cursor",
    ] {
        {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES \
                 ($1, 'projection_seq', '4'), \
                 ($1, 'hot_state_manifest_version', $2), \
                 ($1, 'max_authority_kind_version', $3) \
                 ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
            )
            .bind(*space.as_uuid())
            .bind(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
            .bind(neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'floor_seq'")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            match case {
                "missing_cursor" => {
                    sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
                        .bind(*space.as_uuid())
                        .execute(tx.conn_mut())
                        .await
                        .unwrap();
                }
                "manifest_31" => {
                    sqlx::query(
                        "UPDATE meta SET value = '31' \
                         WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
                    )
                    .bind(*space.as_uuid())
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                }
                "manifest_missing" => {
                    sqlx::query(
                        "DELETE FROM meta WHERE space_id = $1 \
                         AND key = 'hot_state_manifest_version'",
                    )
                    .bind(*space.as_uuid())
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                }
                "manifest_broken" => {
                    sqlx::query(
                        "UPDATE meta SET value = 'broken' \
                         WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
                    )
                    .bind(*space.as_uuid())
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                }
                "pruned_missing_cursor" => {
                    sqlx::query(
                        "INSERT INTO meta (space_id, key, value) VALUES ($1, 'floor_seq', '2') \
                         ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
                    )
                    .bind(*space.as_uuid())
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                    sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
                        .bind(*space.as_uuid())
                        .execute(tx.conn_mut())
                        .await
                        .unwrap();
                }
                _ => unreachable!(),
            }
            tx.commit().await.unwrap();
        }
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let error = match ProjectedStore::open(record.clone()).await {
            Ok(_) => panic!("{case}: PostgreSQL runtime open must fail closed"),
            Err(error) => error,
        };
        assert!(
            matches!(error, StoreError::Corrupt(_)),
            "{case}: unexpected error: {error}"
        );
        assert!(
            error
                .to_string()
                .contains("cannot rebuild projections from seq0"),
            "{case}: {error}"
        );
        if case == "pruned_missing_cursor" {
            assert!(error.to_string().contains("floor_seq=2"), "{case}: {error}");
        } else {
            assert!(error.to_string().contains("at runtime"), "{case}: {error}");
        }
        assert!(
            matches!(
                record.rebuild_projections().await,
                Err(StoreError::Corrupt(_))
            ),
            "{case}: direct PostgreSQL runtime rebuild must fail closed"
        );
        Arc::try_unwrap(record)
            .ok()
            .expect("the record is no longer shared")
            .close()
            .await
            .unwrap();
        assert_eq!(
            postgres_dump(&pool, space).await,
            expected_dump,
            "{case}: a refused open must not clear or rewrite projection rows"
        );
        let expected_cursor = if case == "missing_cursor" || case == "pruned_missing_cursor" {
            None
        } else {
            Some("4")
        };
        assert_eq!(
            postgres_marker(&pool, space, "projection_seq")
                .await
                .as_deref(),
            expected_cursor,
            "{case}: a refused open must not resign the cursor"
        );
    }

    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES \
             ($1, 'projection_seq', '4'), \
             ($1, 'hot_state_manifest_version', $2), \
             ($1, 'max_authority_kind_version', $3) \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .bind(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        .bind(neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'floor_seq'")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    neha_record::entities::verify_hot_state_parity(
        &projected.shared_state().read().unwrap(),
        &expected_state,
    )
    .unwrap();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_forward_manifest_33_is_trusted_and_next_append_writes_32() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-forward-manifest-corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = projected.shared_state().read().unwrap().clone();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = '33' \
             WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    neha_record::entities::verify_hot_state_parity(
        &projected.shared_state().read().unwrap(),
        &expected_state,
    )
    .unwrap();
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some("33"),
        "trusted open must not rewrite a compatible forward marker"
    );
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-forward-manifest-append".to_owned(),
            vec![joined(Id::new(), "Forward")],
        ))
        .await
        .unwrap();
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION),
        "the writer keeps signing manifest 32"
    );
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_missing_core_projection_table_refuses_serve_and_startup() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    sqlx::query("DROP TABLE questions")
        .execute(&admin)
        .await
        .unwrap();
    drop(projected);

    let error = record.projection_metadata().await.unwrap_err();
    assert!(error.to_string().contains("questions"), "{error}");
    let error = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("a missing core projection table was served"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("questions"), "{error}");
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();

    // A fresh startup has no owner URL, so admission must refuse the corrupt
    // schema before any Space is served. A missing baseline table is not a
    // rollout object: expanding cannot recreate it.
    let refused = Store::open_postgres((*pool).clone(), space).await;
    let error = match refused {
        Ok(_) => panic!("startup accepted a missing core projection table"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("missing required Space baseline objects")
            && !error.to_string().contains("--expand"),
        "{error}"
    );
    admin.close().await;
    pool.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

async fn marker(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT value FROM meta WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn sqlite_dump(pool: &sqlx::SqlitePool) -> BTreeMap<String, Vec<String>> {
    let mut dump = BTreeMap::new();
    for table in ProjectionTable::ALL
        .map(ProjectionTable::name)
        .into_iter()
        .chain(["messages_fts"])
    {
        let sql = if table == "messages_fts" {
            format!("SELECT message_id, chat_id, text_folded FROM {table}")
        } else {
            format!("SELECT * FROM {table}")
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(pool)
            .await
            .unwrap();
        let mut values = rows
            .iter()
            .map(|row| {
                (0..row.len())
                    .map(|index| {
                        let value = row.try_get_raw(index).unwrap().to_owned();
                        if value.is_null() {
                            "null".to_owned()
                        } else if let Ok(value) = value.try_decode::<i64>() {
                            format!("i:{value}")
                        } else if let Ok(value) = value.try_decode::<f64>() {
                            format!("r:{value}")
                        } else if let Ok(value) = value.try_decode::<String>() {
                            format!("t:{value}")
                        } else if let Ok(value) = value.try_decode::<Vec<u8>>() {
                            format!("b:{}", hex(&value))
                        } else {
                            panic!("unsupported SQLite value in projection dump")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect::<Vec<_>>();
        values.sort();
        dump.insert(table.to_owned(), values);
    }
    dump
}

#[cfg(feature = "postgres")]
async fn postgres_dump(pool: &sqlx::PgPool, space: Id) -> BTreeMap<String, Vec<String>> {
    let mut dump = BTreeMap::new();
    let mut tx = crate::db::ScopedPgTx::begin_read(pool, space)
        .await
        .unwrap();
    for table in ProjectionTable::ALL.map(ProjectionTable::name) {
        let columns = sqlx::query_scalar::<_, String>(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = $1 \
             AND column_name <> 'space_id' ORDER BY ordinal_position",
        )
        .bind(table)
        .fetch_all(tx.conn_mut())
        .await
        .unwrap();
        let selection = columns
            .iter()
            .map(|column| format!("{column}::text AS {column}"))
            .collect::<Vec<_>>()
            .join(", ");
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {selection} FROM {table}"
        )))
        .fetch_all(tx.conn_mut())
        .await
        .unwrap();
        let mut values = rows
            .iter()
            .map(|row| {
                columns
                    .iter()
                    .map(|column| {
                        row.get::<Option<String>, _>(column.as_str())
                            .map_or_else(|| "null".to_owned(), |value| format!("t:{value}"))
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect::<Vec<_>>();
        values.sort();
        dump.insert(table.to_owned(), values);
    }
    dump
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn close_sqlite(record: Arc<Store>, projected: Arc<ProjectedStore>) {
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
}

#[tokio::test]
async fn sqlite_marker_trust_repairs_missing_stale_ahead_corrupt_and_bad_dto() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap();
    let pool = sqlite_pool(&directory).await;
    let expected_dump = sqlite_dump(&pool).await;
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("4"));
    close_sqlite(record, projected).await;

    for case in [
        "missing",
        "stale",
        "ahead",
        "corrupt",
        "manifest",
        "bad_role",
        "missing_settings",
        "bad_settings_json",
        "bad_run_state",
        "active_run_orphan",
        "authority",
    ] {
        // Insert a valid extra canonical user row. If startup trusts a bad
        // marker, it survives; a real rebuild clears it with the old cache.
        let sentinel = Id::new();
        sqlx::query(
            "INSERT INTO space_users (user_id, display_name, role, authenticator, updated_seq) \
             VALUES (?, 'Sentinel', 'member', 0, 4)",
        )
        .bind(sentinel.to_string())
        .execute(&pool)
        .await
        .unwrap();
        match case {
            "missing" => {
                sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "stale" | "ahead" | "corrupt" => {
                let value = match case {
                    "stale" => "0",
                    "ahead" => "99",
                    _ => "broken",
                };
                sqlx::query("UPDATE meta SET value = ? WHERE key = 'projection_seq'")
                    .bind(value)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "manifest" => {
                sqlx::query(
                    "UPDATE meta SET value = '31' WHERE key = 'hot_state_manifest_version'",
                )
                .execute(&pool)
                .await
                .unwrap();
            }
            "bad_role" => {
                sqlx::query("UPDATE space_users SET role = 'not-a-role'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "missing_settings" => {
                sqlx::query("DELETE FROM space_settings")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "bad_settings_json" => {
                sqlx::query("UPDATE space_settings SET user_order_json = '{'")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "bad_run_state" => {
                let run = Id::new();
                sqlx::query(
                    "INSERT INTO active_runs (run_id, chat_id, bot_id, status, state_json) \
                     VALUES (?, ?, ?, 'running', '{')",
                )
                .bind(run.to_string())
                .bind(Id::new().to_string())
                .bind(Id::new().to_string())
                .execute(&pool)
                .await
                .unwrap();
            }
            "active_run_orphan" => {
                let run = Id::new();
                sqlx::query(
                    "INSERT INTO active_run_entries (run_id, entry_kind, entry_key, data_json) \
                     VALUES (?, 'reply', '0', ?)",
                )
                .bind(run.to_string())
                .bind(json!({"entity":"run_reply","run":run,"ordinal":0,"reply":{"run":run,"step":1,"consumed_steers":[],"content":"orphan","calls":[],"consumed_deliveries":[]}}).to_string())
                .execute(&pool)
                .await
                .unwrap();
            }
            "authority" => {
                sqlx::query(
                    "UPDATE meta SET value = '999' WHERE key = 'max_authority_kind_version'",
                )
                .execute(&pool)
                .await
                .unwrap();
            }
            _ => unreachable!(),
        }

        let record = Arc::new(Store::open(&home).await.unwrap());
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        assert_eq!(
            serde_json::to_value(&*projected.shared_state().read().unwrap()).unwrap(),
            expected_state,
            "{case} rebuilt the wrong State"
        );
        assert_eq!(
            marker(&pool, "projection_seq").await.as_deref(),
            Some("4"),
            "{case}"
        );
        assert_eq!(
            marker(&pool, "hot_state_manifest_version").await.as_deref(),
            Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION),
            "{case}"
        );
        let sentinel_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM space_users WHERE user_id = ?")
                .bind(sentinel.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sentinel_rows, 0, "{case} trusted a stale cache row");
        assert_eq!(sqlite_dump(&pool).await, expected_dump, "{case}");
        close_sqlite(record, projected).await;
    }
    pool.close().await;
}

#[tokio::test]
async fn sqlite_expiry_commit_cold_reads_the_bound_task_and_reclaims_it() {
    let (directory, db, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let task = Id::new();
    let run = Id::new();
    let command = Id::new();
    let approval = Id::new();
    let bot_event = |kind: EventKind, data: serde_json::Value| {
        EventDraft::new(kind, Author::Bot(bot), data).acting(owner)
    };
    let user_event =
        |kind: EventKind, data: serde_json::Value| EventDraft::new(kind, Author::User(owner), data);

    // Commit the N-1 shape: explicit Blocked transition with the wait request,
    // and no reactor-derived reclaim event.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "n-1-expiry:setup".to_owned(),
            vec![
                user_event(
                    EventKind::UserJoined,
                    json!({"display_name": "Owner", "is_admin": false}),
                ),
                user_event(
                    EventKind::ComputerCreated,
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "managed",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                user_event(
                    EventKind::BotCreated,
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                user_event(
                    EventKind::GroupCreated,
                    json!({"group": group, "owner": owner, "name": "Ops"}),
                ),
                user_event(
                    EventKind::GroupGrantSet,
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                user_event(
                    EventKind::MessageAdded,
                    json!({
                        "message": root,
                        "chat": group,
                        "text": "work item",
                        "mentions": [],
                        "all_bots": false,
                    }),
                ),
                user_event(
                    EventKind::TaskCreated,
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": root,
                        "owner": owner,
                        "state": "ready",
                        "tags": [],
                        "needs": [],
                    }),
                ),
                bot_event(
                    EventKind::TaskStateChanged,
                    json!({
                        "task": task,
                        "state": "claimed",
                        "run": run,
                        "bot": bot,
                        "by": owner,
                    }),
                ),
                bot_event(
                    EventKind::RunQueued,
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "message": root,
                        "command": command,
                    }),
                ),
                bot_event(
                    EventKind::RunStarted,
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "message": root,
                        "command": command,
                    }),
                ),
                bot_event(
                    EventKind::TaskStateChanged,
                    json!({
                        "task": task,
                        "state": "blocked",
                        "run": run,
                        "bot": bot,
                        "by": owner,
                    }),
                ),
                bot_event(
                    EventKind::ApprovalRequested,
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": group,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "call-1",
                        "tool": "shell",
                        "arguments": {"command": "true"},
                        "summary": "shell: true",
                        "reason": "rule",
                        "rule": null,
                        "lasting_scope": null,
                        "cautions": ["not_undoable"],
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(
        projected
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the Task projection row")
            .state,
        neha::record::TaskState::Blocked
    );

    // The expiry commits alone in a later batch. Its production cold read must
    // load the active-run-bound Task so the N-1 compatibility rule can reclaim
    // it; without the SQL chase the Task would stay Blocked.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "n-1-expiry:approval-expired".to_owned(),
            vec![bot_event(
                EventKind::ApprovalExpired,
                json!({"approval": approval, "run": run}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        projected
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the Task projection row")
            .state,
        neha::record::TaskState::Claimed,
        "the expiry cold read must reclaim the N-1 Blocked Task"
    );
    close_sqlite(record, projected).await;

    // The reclaim is persisted in the projection row across a cold reopen.
    let record = Arc::new(Store::open(&db).await.unwrap());
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(
        reopened
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the persisted Task projection row")
            .state,
        neha::record::TaskState::Claimed
    );
    close_sqlite(record, reopened).await;
    let _ = directory;
}

#[tokio::test]
async fn sqlite_seq0_fresh_needs_no_rebuild_but_corrupt_empty_cache_rebuilds() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let pool = sqlite_pool(&directory).await;
    assert_eq!(projected.seq(), Seq::ZERO);
    assert_eq!(marker(&pool, "projection_seq").await, None);
    let settings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_settings WHERE singleton = 'singleton'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings, 0, "a fresh Space should not rebuild");
    close_sqlite(record, projected).await;

    sqlx::query("INSERT INTO meta (key, value) VALUES ('projection_seq', 'broken')")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(projected.seq(), Seq::ZERO);
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("0"));
    let settings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_settings WHERE singleton = 'singleton'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings, 1);
    close_sqlite(record, projected).await;

    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (1, 'invitation_changed', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_failure_leaves_no_marker_and_retry_converges() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:failure-corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = projected.shared_state().read().unwrap().clone();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_rebuild_marker BEFORE INSERT ON meta \
         WHEN NEW.key = 'projection_seq' \
         BEGIN SELECT RAISE(ABORT, 'injected rebuild marker failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    let entities: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        entities > 0,
        "the failed rebuild had no replayed entity rows"
    );
    assert!(
        messages > 0,
        "the failed rebuild had no replayed projection rows"
    );

    sqlx::query("DROP TRIGGER reject_rebuild_marker")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    neha_record::entities::verify_hot_state_parity(
        &projected.shared_state().read().unwrap(),
        &expected_state,
    )
    .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("4"));
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_interrupted_rebuild_retry_restores_file_scopes() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let (chat, file, drafts) = file_corpus();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:interrupted-file-scopes".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_rebuild_marker BEFORE INSERT ON meta \
         WHEN NEW.key = 'projection_seq' \
         BEGIN SELECT RAISE(ABORT, 'injected rebuild marker failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    let interrupted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM file_scopes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        interrupted > 0,
        "the interrupted rebuild had no File-scope rows"
    );

    sqlx::query("DROP TRIGGER reject_rebuild_marker")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert!(
        projected
            .reader()
            .files_in_scope(chat, vec![file])
            .await
            .unwrap()
            .contains_key(&file)
    );
    let scoped: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM file_scopes WHERE chat_id = ? AND file_id = ?")
            .bind(chat.to_string())
            .bind(file.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(scoped, 1, "the retry did not converge");
    assert_eq!(
        marker(&pool, "hot_state_manifest_version").await.as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_raw_append_invalidates_marker_and_rebuild_restores_trust() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:planned".to_owned(),
            vec![joined(first, "First")],
        ))
        .await
        .unwrap();
    let pool = sqlite_pool(&directory).await;
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("1"));

    record
        .append(AppendRequest::new(
            Id::new(),
            "recovery:raw".to_owned(),
            vec![joined(second, "Second")],
        ))
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    record.enforce_projection_marker_guard_for_test();
    let error = projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:must-refuse".to_owned(),
            vec![joined(third, "Third")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::Closed), "{error}");
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    assert_eq!(marker(&pool, "projection_seq").await, None);
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(projected.shared_state().read().unwrap().users.len(), 2);
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("2"));
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:after-rebuild".to_owned(),
            vec![joined(third, "Third")],
        ))
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("3"));
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_allows_presentation_gaps_across_pages_and_marks_cursor() {
    let directory = tempdir().unwrap();
    let home = sqlite_db_path(directory.path());
    let record = Store::open(&home).await.unwrap();
    let pool = sqlite_pool(&directory).await;
    for index in 0..REPLAY_AUTHORITY_EVENTS {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:gap:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
        if gap_after(index + 1) {
            let seq = record.last_seq().await.unwrap().next().unwrap();
            sqlx::query(
                "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
                 VALUES (?, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
            )
            .bind(seq.as_i64())
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("UPDATE meta SET value = ? WHERE key = 'last_seq'")
                .bind(seq.as_i64().to_string())
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    let last = record.last_seq().await.unwrap().next().unwrap();
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (?, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .bind(last.as_i64())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE meta SET value = ? WHERE key = 'last_seq'")
        .bind(last.as_i64().to_string())
        .execute(&pool)
        .await
        .unwrap();
    record.close().await.unwrap();

    let last_authority: i64 =
        sqlx::query_scalar("SELECT MAX(seq) FROM events WHERE kind <> 'future_presentation'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(last_authority < last.as_i64());
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(projected.seq(), last);
    assert!(projected.shared_state().read().unwrap().users.is_empty());
    assert_eq!(
        marker(&pool, "projection_seq").await.as_deref(),
        Some(last.as_i64().to_string().as_str())
    );
    let settings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_settings WHERE singleton = 'singleton'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settings, 1);
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_rebuild_rejects_a_missing_physical_authority_row() {
    let directory = tempdir().unwrap();
    let home = sqlite_db_path(directory.path());
    let record = Store::open(&home).await.unwrap();
    for index in 0..3 {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:missing:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
    }
    record.close().await.unwrap();
    let pool = sqlite_pool(&directory).await;
    sqlx::query("DELETE FROM events WHERE seq = 2")
        .execute(&pool)
        .await
        .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_all_unknown_presentation_rebuild_writes_settings_once() {
    let directory = tempdir().unwrap();
    let home = sqlite_db_path(directory.path());
    let record = Store::open(&home).await.unwrap();
    record.close().await.unwrap();
    let pool = sqlite_pool(&directory).await;
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (1, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE meta SET value = '1' WHERE key = 'last_seq'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(projected.seq(), Seq::from_i64(1).unwrap());
    close_sqlite(record, projected).await;

    let pool = sqlite_pool(&directory).await;
    let settings: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_settings WHERE singleton = 'singleton'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        settings, 1,
        "unknown Presentation events still need settings"
    );
    sqlx::query(
        "CREATE TRIGGER reject_entity_rebuild BEFORE DELETE ON space_settings \
         BEGIN SELECT RAISE(ABORT, 'trusted startup rebuilt entities'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(projected.seq(), Seq::from_i64(1).unwrap());
    close_sqlite(record, projected).await;
}

#[tokio::test]
async fn sqlite_rebuild_rejects_extra_tail_before_appending_future_state() {
    let directory = tempdir().unwrap();
    let home = sqlite_db_path(directory.path());
    let record = Store::open(&home).await.unwrap();
    for index in 0..2 {
        record
            .append(AppendRequest::new(
                Id::new(),
                format!("replay:extra:{index}"),
                vec![invitation()],
            ))
            .await
            .unwrap();
    }
    let pool = sqlite_pool(&directory).await;
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (3, 'future_presentation', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();

    assert!(record.rebuild_projections().await.is_err());
    assert_eq!(marker(&pool, "projection_seq").await, None);
    assert_eq!(record.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
    drop(record);
    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn sqlite_trusted_startup_uses_o1_bounds_and_offline_verify_catches_missing_middle_event() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let users = [Id::new(), Id::new(), Id::new()];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:trusted-gap".to_owned(),
            users.iter().map(|user| joined(*user, "Trusted")).collect(),
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;
    let pool = sqlite_pool(&directory).await;
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("3"));
    sqlx::query("DELETE FROM events WHERE seq = 2")
        .execute(&pool)
        .await
        .unwrap();

    // Hot startup verifies O(1) bounds (no full-table COUNT(*) scan on events)
    // and trusts the intact projection at seq=3.
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(
        projected.last_seq().await.unwrap(),
        Seq::from_i64(3).unwrap()
    );
    close_sqlite(record, projected).await;

    // Offline `neha db verify` performs the full continuity check and catches
    // the missing interior event seq=2.
    let err = crate::store::sqlite::verify_database(&home)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("events shape"),
        "offline verify must reject missing middle event: {err}"
    );
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_untrusted_marker_fails_closed_then_offline_rebuild_recovers() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-corpus".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let expected_state = projected.shared_state().read().unwrap().clone();
    let last = projected.last_seq().await.unwrap();
    assert_eq!(last, Seq::from_i64(4).unwrap());
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();

    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let before = postgres_dump(&pool, space).await;

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let error = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("PostgreSQL runtime open must fail closed without projection_seq"),
        Err(error) => error,
    };
    assert!(
        matches!(error, StoreError::Corrupt(ref reason)
            if reason.contains("cannot rebuild projections from seq0 at runtime")
                && reason.contains("projection_seq is missing")),
        "unexpected error: {error}"
    );
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(postgres_marker(&pool, space, "projection_seq").await, None);
    assert_eq!(
        postgres_dump(&pool, space).await,
        before,
        "a refused open must not clear or rewrite projection rows"
    );

    // Offline migration rebuild remains the legal seq0 recovery path.
    offline_pg_rebuild(&pool, space).await;
    assert_eq!(
        postgres_marker(&pool, space, "projection_seq")
            .await
            .as_deref(),
        Some("4")
    );
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    neha_record::entities::verify_hot_state_parity(
        &projected.shared_state().read().unwrap(),
        &expected_state,
    )
    .unwrap();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the record is no longer shared")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

/// Appends active-run metadata, decided active-run Approval/Question, answered
/// VaultRequest on a finished run, and Standing Work / revivable-approval
/// wakeup fixtures on top of the parity corpus.
async fn append_hot_hydration_edge_cases(projected: &ProjectedStore) -> (Id, Id, Id, Id) {
    let _ids = append_parity_corpus(projected).await;
    let (owner, bot, chat, computer) = {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        let chat = state.chats.values().next().expect("a parity chat");
        let bot_view = &state.bots[&chat.bot];
        (chat.owner, chat.bot, chat.id, bot_view.computer)
    };
    let active_msg = Id::new();
    let steer_msg = Id::new();
    let active_run = Id::new();
    let decided_approval = Id::new();
    let decided_question = Id::new();
    let question_answer = Id::new();
    let finished_vault_msg = Id::new();
    let finished_vault_run = Id::new();
    let answered_vault_req = Id::new();
    let revivable_msg = Id::new();
    let revivable_run = Id::new();
    let revivable_approval = Id::new();
    let app_ctx = json!([{
        "message": active_msg,
        "text": "active-app-context",
    }]);
    let steer_ctx = json!([{
        "message": steer_msg,
        "text": "steer-app-context",
    }]);

    // 1. Active run with app_context, steer app_context, decided Approval, and
    //    decided Question — both cards must remain in space_entities while
    //    `active_run` is active.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "hydrate:active-run-cards".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": active_msg,
                        "chat": chat,
                        "text": "start active",
                        "runs": [active_run],
                        "app_context": app_ctx,
                    }),
                )
                .at_version(3),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": active_run,
                        "chat": chat,
                        "bot": bot,
                        "command": active_run,
                        "message": active_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": active_run,
                        "chat": chat,
                        "bot": bot,
                        "command": active_run,
                        "message": active_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": steer_msg,
                        "chat": chat,
                        "text": "steer active",
                        "app_context": steer_ctx,
                    }),
                )
                .at_version(3),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({
                        "run": active_run,
                        "message": steer_msg,
                    }),
                ),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": decided_approval,
                        "run": active_run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "c-approve",
                        "tool": "shell",
                        "arguments": {"command": "echo hi"},
                        "summary": "echo hi",
                        "reason": "rule",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    json!({
                        "approval": decided_approval,
                        "run": active_run,
                        "allow": true,
                        "lasting": false,
                        "user": owner,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": decided_question,
                        "chat": chat,
                        "text": "Pick one",
                        "run": active_run,
                        "card": {
                            "kind": "question",
                            "question": decided_question,
                            "input": {"text": "Pick one"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": decided_question,
                        "message": decided_question,
                        "run": active_run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 1,
                        "call": "c-question",
                        "input": {"text": "Pick one"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": question_answer,
                        "chat": chat,
                        "text": "Option A",
                    }),
                ),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    json!({
                        "question": decided_question,
                        "run": active_run,
                        "user": owner,
                        "message": question_answer,
                        "decision": {"kind": "answered", "text": "Option A"},
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    // 2. Finished Run with an answered VaultRequest (must stay resident in
    //    space_entities) and a second finished Run with an unresolved pending
    //    Approval (stays resident via approvals for late decision revival).
    projected
        .append(AppendRequest::new(
            Id::new(),
            "hydrate:vault-and-revivable".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": finished_vault_msg,
                        "chat": chat,
                        "text": "need key",
                        "runs": [finished_vault_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": finished_vault_run,
                        "chat": chat,
                        "bot": bot,
                        "command": finished_vault_run,
                        "message": finished_vault_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": finished_vault_run,
                        "chat": chat,
                        "bot": bot,
                        "command": finished_vault_run,
                        "message": finished_vault_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": answered_vault_req,
                        "run": finished_vault_run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "c-vault",
                        "kind": "secret",
                        "name": "api-key",
                        "label": "API Key",
                        "purpose": "test",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::CredentialExpired,
                    Author::Bot(bot),
                    json!({
                        "request": answered_vault_req,
                        "run": finished_vault_run,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultAnswered,
                    Author::Bot(bot),
                    json!({
                        "run": finished_vault_run,
                        "step": 1,
                        "call": "c-vault",
                        "answer": "expired",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": finished_vault_run,
                        "status": "succeeded",
                        "usage": null,
                        "reply": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": revivable_msg,
                        "chat": chat,
                        "text": "revivable run",
                        "runs": [revivable_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": revivable_run,
                        "chat": chat,
                        "bot": bot,
                        "command": revivable_run,
                        "message": revivable_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": revivable_run,
                        "chat": chat,
                        "bot": bot,
                        "command": revivable_run,
                        "message": revivable_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": revivable_approval,
                        "run": revivable_run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "c-revivable",
                        "tool": "shell",
                        "arguments": {"command": "echo revivable"},
                        "summary": "echo revivable",
                        "reason": "rule",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": revivable_run,
                        "status": "cancelled",
                        "usage": null,
                        "reply": null,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    (
        active_run,
        decided_approval,
        decided_question,
        answered_vault_req,
    )
}

#[tokio::test]
async fn sqlite_trusted_reopen_hydrates_hot_control_state_and_wakeup_identically_to_replay() {
    let (_directory, home, record, projected) = sqlite_fixture().await;
    let (active_run, decided_approval, decided_question, answered_vault_req) =
        append_hot_hydration_edge_cases(&projected).await;
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let hot = metadata.hot_projections.as_ref().unwrap();
    let hydrated = neha_record::entities::hydrate_hot_state(hot).unwrap();
    assert!(hydrated.attended_runs.contains(&active_run));
    assert!(hydrated.run_app_contexts.contains_key(&active_run));
    assert!(
        hydrated.questions.contains_key(&decided_question),
        "decided question on active run must stay hydrated until the run ends"
    );
    assert!(
        record
            .reader()
            .approval_by_id(decided_approval)
            .await
            .unwrap()
            .is_some(),
        "decided approval remains readable from SQL approvals"
    );
    assert!(
        record
            .reader()
            .vault_request(answered_vault_req)
            .await
            .unwrap()
            .is_some(),
        "answered VaultRequest remains readable from SQL vault_requests"
    );

    // Reopen runs shadow parity for both Hot State and WakeupState.
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    let (bot, owner) = {
        let state = reopened.shared_state();
        let guard = state.read().unwrap();
        let run = &guard.runs[&active_run];
        (run.bot, run.acting)
    };
    // Finishing the active run must drop its decided Approval & Question from
    // space_entities while keeping the answered VaultRequest resident.
    reopened
        .append(AppendRequest::new(
            Id::new(),
            "hydrate:finish-active".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": active_run,
                        "status": "succeeded",
                        "usage": null,
                        "reply": null,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    close_sqlite(record, reopened).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let after =
        neha_record::entities::hydrate_hot_state(metadata.hot_projections.as_ref().unwrap())
            .unwrap();
    assert!(
        !after.questions.contains_key(&decided_question),
        "decided question must be evicted once its run finishes"
    );
    assert!(
        record
            .reader()
            .vault_request(answered_vault_req)
            .await
            .unwrap()
            .is_some()
    );
    let reopened_again = ProjectedStore::open(record.clone()).await.unwrap();
    close_sqlite(record, reopened_again).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_trusted_reopen_hydrates_hot_control_state_and_wakeup_identically_to_replay() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
    let space = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let (active_run, decided_approval, decided_question, answered_vault_req) =
        append_hot_hydration_edge_cases(&projected).await;
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let hydrated =
        neha_record::entities::hydrate_hot_state(metadata.hot_projections.as_ref().unwrap())
            .unwrap();
    assert!(hydrated.attended_runs.contains(&active_run));
    assert!(hydrated.questions.contains_key(&decided_question));
    assert!(
        record
            .reader()
            .approval_by_id(decided_approval)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        record
            .reader()
            .vault_request(answered_vault_req)
            .await
            .unwrap()
            .is_some()
    );
    // Trusted open verifies full Hot State + WakeupState parity on PG without snapshots.
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    assert!(
        reopened
            .shared_state()
            .read()
            .unwrap()
            .attended_runs
            .contains(&active_run)
    );
    reopened.checkpoint().await.unwrap();
    drop(reopened);
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn sqlite_deleted_groups_after_failed_runs_clear_chat_runs_and_pass_trusted_reopen() {
    let (_directory, home, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group_deleted = Id::new();
    let group_sole_user = Id::new();
    let (msg_a, run_a, msg_b, run_b) = (Id::new(), Id::new(), Id::new(), Id::new());
    projected
        .append(AppendRequest::new(
            Id::new(),
            "hydrate:failed-group-deletes".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                joined(member, "Member"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                        "name": "Box",
                        "space": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Bot",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group_deleted, "owner": owner, "name": "Deleted"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group_deleted,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": msg_a, "chat": group_deleted, "text": "fail a", "runs": [run_a]}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run_a, "chat": group_deleted, "bot": bot, "command": run_a, "message": msg_a}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run_a, "chat": group_deleted, "bot": bot, "command": run_a, "message": msg_a}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run_a, "status": "failed", "error": "boom", "usage": null, "reply": null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::GroupDeleted,
                    Author::User(owner),
                    json!({"group": group_deleted, "deleted_by": owner, "members": [owner], "was_public": false}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(member),
                    json!({"group": group_sole_user, "owner": member, "name": "Solo"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(member),
                    json!({
                        "group": group_sole_user,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(member),
                    json!({"message": msg_b, "chat": group_sole_user, "text": "fail b", "runs": [run_b]}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run_b, "chat": group_sole_user, "bot": bot, "command": run_b, "message": msg_b}),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run_b, "chat": group_sole_user, "bot": bot, "command": run_b, "message": msg_b}),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run_b, "status": "failed", "error": "boom", "usage": null, "reply": null}),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::UserRemoved,
                    Author::User(member),
                    json!({"user": member, "owner": owner}),
                ),
            ],
        ))
        .await
        .unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        assert!(!state.chat_runs.contains_key(&group_deleted));
        assert!(!state.chat_runs.contains_key(&group_sole_user));
    }
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    close_sqlite(record, reopened).await;
}

#[tokio::test]
async fn sqlite_corrupt_hot_projection_tables_trigger_automatic_rebuild() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let task = Id::new();
    let page = Id::new();
    let run_msg = Id::new();
    let run = Id::new();
    let action = Id::new();
    let approval = Id::new();

    projected
        .append(AppendRequest::new(
            Id::new(),
            "hot-proj:setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Helper",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Team"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": root_msg, "chat": group, "text": "Task root"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({"task": task, "group": group, "root_message": root_msg, "owner": owner, "state": "ready"}),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": chat,
                        "title": "Spec",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": run_msg, "chat": chat, "text": "run", "runs": [run]}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": run_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": run_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(bot),
                    json!({"run": run, "step": 1, "tool_calls": 1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": action,
                        "run": run,
                        "step": 1,
                        "tool": "shell",
                        "arguments": {"command": "echo hi"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": action,
                        "index": 0,
                        "step": 1,
                        "call": "c1",
                        "tool": "shell",
                        "arguments": {"command": "echo hi"},
                        "summary": "echo hi",
                        "reason": "rule",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let expected_seq = projected.seq().as_i64().to_string();
    let pool = sqlite_pool(&directory).await;
    let expected_dump = sqlite_dump(&pool).await;
    close_sqlite(record, projected).await;

    for (case, expected_reason) in [
        ("runs_ahead", "runs"),
        ("runs_bad_steps", "runs"),
        ("run_actions_ahead", "run_actions"),
        ("run_actions_bad_arguments", "run_actions"),
        ("runs_status_mismatch", "runs"),
        ("runs_missing_active", "runs"),
    ] {
        // Insert a valid sentinel user row; only a full rebuild clears it.
        let sentinel = Id::new();
        sqlx::query(
            "INSERT INTO space_users (user_id, display_name, role, authenticator, updated_seq) \
             VALUES (?, 'Sentinel', 'member', 0, 1)",
        )
        .bind(sentinel.to_string())
        .execute(&pool)
        .await
        .unwrap();

        match case {
            "runs_ahead" => {
                sqlx::query("UPDATE runs SET seq = 99999 WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "runs_bad_steps" => {
                sqlx::query("UPDATE runs SET steps_json = '{bad' WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "run_actions_ahead" => {
                sqlx::query("UPDATE run_actions SET seq = 99999 WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "run_actions_bad_arguments" => {
                sqlx::query("UPDATE run_actions SET arguments_json = '{bad' WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "runs_status_mismatch" => {
                sqlx::query("UPDATE runs SET status = 'running' WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "runs_missing_active" => {
                sqlx::query("DELETE FROM runs WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let record = Arc::new(Store::open(&home).await.unwrap());
        let metadata = record.projection_metadata().await.unwrap();
        assert!(
            matches!(
                metadata.trust(crate::schema::build_schema_version()),
                neha_record::projection::ProjectionTrust::Rebuild(ref reason)
                    if reason.contains(expected_reason)
            ),
            "{case} must fail closed to Rebuild naming {expected_reason}, got {:?}",
            metadata.trust(crate::schema::build_schema_version())
        );
        let reopened = ProjectedStore::open(record.clone()).await.unwrap();
        assert_eq!(
            marker(&pool, "projection_seq").await.as_deref(),
            Some(expected_seq.as_str()),
            "{case}"
        );
        let sentinel_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM space_users WHERE user_id = ?")
                .bind(sentinel.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sentinel_rows, 0, "{case} trusted a corrupt cache");
        assert_eq!(sqlite_dump(&pool).await, expected_dump, "{case}");
        close_sqlite(record, reopened).await;
    }
    pool.close().await;
}

#[tokio::test]
async fn sqlite_cold_reopen_late_revival_preserves_skipped_steps_and_finished_shell_actions() {
    let (_directory, home, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let msg = Id::new();
    let run = Id::new();
    let action = Id::new();
    let approval = Id::new();
    let shell_sha = "a".repeat(64);

    projected
        .append(AppendRequest::new(
            Id::new(),
            "revival:setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Helper",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": msg, "chat": chat, "text": "check shell", "runs": [run]}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "tool_calls": 2,
                        "skipped": [{"call": "call-skip", "text": "skipped by guard", "index": 1}],
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": action,
                        "run": run,
                        "step": 1,
                        "tool": "shell",
                        "arguments": {"command": "echo hi"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": action,
                        "run": run,
                        "step": 1,
                        "tool": "shell",
                        "status": "succeeded",
                        "output": "hi\n",
                        "shell": {
                            "exit_code": 0,
                            "stdout_sha256": shell_sha,
                            "stdout": "hi\n",
                            "stdout_truncated": false,
                            "stdout_complete": true,
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 1,
                        "step": 2,
                        "call": "call-approve",
                        "tool": "shell",
                        "arguments": {"command": "echo after"},
                        "summary": "echo after",
                        "reason": "rule",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "status": "cancelled",
                        "usage": null,
                        "reply": null,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;

    // 1. Cold reopen: terminal Run is evicted from Hot State, pending Approval
    //    stays hydrated via approvals.
    let record = Arc::new(Store::open(&home).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    assert!(
        !reopened
            .shared_state()
            .read()
            .unwrap()
            .runs
            .contains_key(&run)
    );

    // 2. Late approval decision revives the terminal Run via RunRow::into_view
    //    cold read and rewrites runs + active_run.
    reopened
        .append(AppendRequest::new(
            Id::new(),
            "revival:decide".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    json!({
                        "approval": approval,
                        "run": run,
                        "allow": true,
                        "lasting": false,
                        "user": owner,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    close_sqlite(record, reopened).await;

    // 3. Second cold reopen must hydrate the revived active Run from runs
    //    with `step.skipped`, `action.finished`, and `action.shell` intact and
    //    100% identical to full event replay.
    let record = Arc::new(Store::open(&home).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let hydrated =
        neha_record::entities::hydrate_hot_state(metadata.hot_projections.as_ref().unwrap())
            .unwrap();
    let mut replayed = neha_record::state::ReplayState::default();
    record.replay(&mut replayed).await.unwrap();

    let revived = &hydrated.runs[&run];
    let expected = &replayed.run_record(run).unwrap();
    assert_eq!(revived.status, neha_record::state::RunStatus::Running);
    assert_eq!(revived.status, expected.status);
    assert_eq!(revived.steps.len(), 1);
    assert_eq!(revived.steps[0].skipped.len(), 1);
    assert_eq!(revived.steps[0].skipped[0].call, "call-skip");
    assert_eq!(revived.steps[0].skipped[0].text, "skipped by guard");
    assert_eq!(revived.steps[0].skipped[0].index, Some(1));
    assert_eq!(revived.actions.len(), 1);
    assert!(revived.actions[0].finished);
    let shell = revived.actions[0]
        .shell
        .as_deref()
        .expect("revived shell action must preserve structured ShellOutput");
    assert_eq!(shell.exit_code, Some(0));
    assert_eq!(shell.stdout, "hi\n");
    assert_eq!(revived.steps, expected.steps);
    assert_eq!(revived.actions, expected.actions);
    let replayed_approvals: std::collections::HashMap<_, _> =
        replayed.cold_snapshot().approvals.into_iter().collect();
    let stored_approvals: std::collections::HashMap<_, _> = record
        .reader()
        .approvals_for_run(run)
        .await
        .unwrap()
        .into_iter()
        .map(|view| (view.approval, view))
        .collect();
    assert_eq!(
        stored_approvals, replayed_approvals,
        "reopen reads back the projected Approval rows the replay produced"
    );

    let reopened_again = ProjectedStore::open(record.clone()).await.unwrap();
    close_sqlite(record, reopened_again).await;
}

/// Appends one active Run whose credential request is answered by a grant.
///
/// A persistent grant joins the Bot to the entry's sharing and is undone here;
/// a one-off grant leaves the sharing alone. Returns `(owner, bot, run, entry)`.
async fn append_vault_grant_case(projected: &ProjectedStore, persistent: bool) -> (Id, Id, Id, Id) {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let entry = Id::new();
    let request = Id::new();
    let mut drafts = vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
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
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::VaultSaved,
            Author::User(owner),
            json!({
                "entry": entry,
                "owner": owner,
                "kind": "secret",
                "name": "shared-deploy",
                "label": "Shared deploy key",
                "hint": "Use it to deploy",
                "bots": {"chosen": []},
                "request": null,
                "replaced": null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::VaultRequested,
            Author::Bot(bot),
            json!({
                "request": request,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-1",
                "kind": "secret",
                "name": "deploy-key",
                "label": "Deploy key",
                "purpose": "Push the release",
                "replace": null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::VaultRequestGranted,
            Author::User(owner),
            json!({
                "request": request,
                "run": run,
                "entry": entry,
                "bot": bot,
                "persistent": persistent,
            }),
        )
        .acting(owner),
    ];
    if persistent {
        // The User revokes the Bot again before the restart.
        drafts.push(
            EventDraft::new(
                EventKind::VaultUpdated,
                Author::User(owner),
                json!({
                    "entry": entry,
                    "owner": owner,
                    "label": "Shared deploy key",
                    "hint": "Use it to deploy",
                    "bots": {"chosen": []},
                    "value_replaced": false,
                }),
            )
            .acting(owner),
        );
    }
    projected
        .append(AppendRequest::new(
            Id::new(),
            "vault-grant".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    (owner, bot, run, entry)
}

#[tokio::test]
async fn a_restart_does_not_revive_a_revoked_persistent_grant() {
    let (_directory, home, record, projected) = sqlite_fixture().await;
    let (owner, bot, run, entry) = append_vault_grant_case(&projected, true).await;
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let state = projected.shared_state().read().unwrap().clone();
    assert!(
        state.vault_run_grants.is_empty(),
        "a persistent grant is not a run grant: {}",
        state.vault_run_grants.len()
    );
    assert!(
        state.usable_vault_entries(owner, bot, Some(run)).is_empty(),
        "the revoked Bot cannot use the entry after the restart"
    );
    assert_eq!(
        state.vault_entry(entry).map(|view| view.bots.clone()),
        Some(neha::vault::VaultBots::Chosen(Vec::new()))
    );
}

#[tokio::test]
async fn a_restart_keeps_a_one_off_grant_for_its_run() {
    let (_directory, home, record, projected) = sqlite_fixture().await;
    let (owner, bot, run, entry) = append_vault_grant_case(&projected, false).await;
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let state = projected.shared_state().read().unwrap().clone();
    assert!(
        state.vault_run_grants.contains(&(run, entry)),
        "a one-off grant is rebuilt for its still-active Run"
    );
    assert_eq!(
        state
            .usable_vault_entries(owner, bot, Some(run))
            .first()
            .map(|view| view.entry),
        Some(entry)
    );
    assert!(
        state.usable_vault_entries(owner, bot, None).is_empty(),
        "the one-off grant never joins the persistent Vault"
    );
}

#[tokio::test]
async fn sqlite_catch_up_replays_only_tail_even_after_floor_seq_pruning() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:catchup-base".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    let base_seq = projected.last_seq().await.unwrap();
    assert_eq!(base_seq, Seq::from_i64(4).unwrap());
    close_sqlite(record, projected).await;

    // Append two tail events directly via the raw Store (leaving projection_seq = 4
    // behind last_seq = 6) and prune events 1..=2 with floor_seq = 2 so a seq0
    // rebuild is impossible; startup must hydrate seq=4 and catch up 5..=6.
    let raw = Store::open(&home).await.unwrap();
    let extra_a = Id::new();
    let extra_b = Id::new();
    raw.append(AppendRequest::new(
        Id::new(),
        "recovery:catchup-tail".to_owned(),
        vec![joined(extra_a, "TailA"), joined(extra_b, "TailB")],
    ))
    .await
    .unwrap();
    raw.close().await.unwrap();

    // Restore the lagging projection marker at seq=4 (raw Store::append clears
    // projection markers when invoked without a CommitPlan) and prune events
    // 1..=2 with floor_seq=2 so a seq0 rebuild is impossible.
    let pool = sqlite_pool(&directory).await;
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES \
         ('projection_seq', '4'), \
         ('hot_state_manifest_version', ?), \
         ('max_authority_kind_version', ?), \
         ('floor_seq', '2') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    .bind(neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM events WHERE seq <= 2")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("4"));

    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(
        projected.last_seq().await.unwrap(),
        Seq::from_i64(6).unwrap()
    );
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("6"));
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        assert!(state.users.contains_key(&extra_a));
        assert!(state.users.contains_key(&extra_b));
        assert_eq!(state.users.len(), 3);
    }
    close_sqlite(record, projected).await;

    // Offline verify succeeds on the pruned window 3..=6 and rejects an interior hole.
    let report = crate::store::sqlite::verify_database(&home).await.unwrap();
    assert_eq!(report.last_seq, 6);
    assert_eq!(report.floor_seq, 2);
    assert_eq!(report.event_count, 4);
    assert_eq!(report.min_seq, Some(3));
    assert_eq!(report.max_seq, Some(6));
    assert_eq!(report.status, "ok");

    // Trailing unknown presentation event during CatchUp still advances projection_seq to last_seq.
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (7, 'future_presentation_card', 'presentation', 1, 0, '{}', NULL, NULL, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE meta SET value = '7' WHERE key = 'last_seq'")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(
        projected.last_seq().await.unwrap(),
        Seq::from_i64(7).unwrap()
    );
    assert_eq!(marker(&pool, "projection_seq").await.as_deref(), Some("7"));
    close_sqlite(record, projected).await;

    sqlx::query("DELETE FROM events WHERE seq = 4")
        .execute(&pool)
        .await
        .unwrap();
    let err = crate::store::sqlite::verify_database(&home)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("events shape"), "{err}");
    pool.close().await;
}

#[tokio::test]
async fn sqlite_pruned_floor_seq_refuses_seq0_rebuild_and_preserves_authoritative_tables() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pruned-refuse".to_owned(),
            recovery_corpus(),
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;

    let pool = sqlite_pool(&directory).await;
    let entities_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    let messages_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(entities_before > 0 && messages_before > 0);

    sqlx::query("INSERT INTO meta (key, value) VALUES ('floor_seq', '2')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
        .execute(&pool)
        .await
        .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    let err = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("opening a pruned Space without projection_seq must fail closed"),
        Err(error) => error,
    };
    assert!(
        err.to_string().contains("floor_seq=2"),
        "expected floor_seq diagnostic: {err}"
    );
    let rebuild_err = record.rebuild_projections().await.unwrap_err();
    assert!(
        rebuild_err.to_string().contains("floor_seq=2"),
        "rebuild_projections must refuse when floor_seq > 0: {rebuild_err}"
    );
    let mut replay_state = neha_record::state::ReplayState::default();
    let replay_err = record.replay(&mut replay_state).await.unwrap_err();
    assert!(
        replay_err.to_string().contains("floor_seq=2"),
        "replay must refuse when floor_seq > 0: {replay_err}"
    );
    Arc::try_unwrap(record)
        .ok()
        .expect("failed open released record")
        .close()
        .await
        .unwrap();

    // Authoritative entity and projection tables must remain completely intact.
    let entities_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    let messages_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(entities_after, entities_before);
    assert_eq!(messages_after, messages_before);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_resumable_rebuild_checkpoints_and_resumes_across_batches_with_cold_snapshots() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let (chat, file, mut drafts) = file_corpus();
    let owner = Id::new();
    drafts.push(joined(owner, "BatchOwner"));
    // Exceed REBUILD_PAGE_SIZE (256) so rebuild runs across 2 batches and
    // exercises cold reads and cold snapshots across batch boundaries.
    for i in 0..270 {
        let msg = Id::new();
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": msg,
                "chat": chat,
                "text": format!("message-{i}"),
                "file": if i == 265 { Some(file) } else { None::<Id> },
            }),
        ));
    }
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:multi-batch".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let total_seq = projected.last_seq().await.unwrap();
    assert!(total_seq.as_i64() > 256);
    let expected_state = projected.shared_state().read().unwrap().clone();
    close_sqlite(record, projected).await;

    let pool = sqlite_pool(&directory).await;
    let expected_dump = sqlite_dump(&pool).await;
    sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
        .execute(&pool)
        .await
        .unwrap();
    // Abort on the 2nd batch's rebuild_cursor checkpoint (> 256) after batch 1 commits.
    sqlx::query(
        "CREATE TRIGGER abort_second_batch BEFORE UPDATE ON meta \
         WHEN NEW.key = 'rebuild_cursor' AND CAST(NEW.value AS INTEGER) > 256 \
         BEGIN SELECT RAISE(ABORT, 'injected second-batch failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("failed open released record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    assert_eq!(
        marker(&pool, "rebuild_cursor").await.as_deref(),
        Some("256")
    );

    // Drop the fault trigger; retry must resume from seq=256 and converge identically.
    sqlx::query("DROP TRIGGER abort_second_batch")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    neha_record::entities::verify_hot_state_parity(
        &projected.shared_state().read().unwrap(),
        &expected_state,
    )
    .unwrap();
    assert_eq!(
        marker(&pool, "projection_seq").await.as_deref(),
        Some(total_seq.as_i64().to_string().as_str())
    );
    assert_eq!(marker(&pool, "rebuild_cursor").await, None);
    assert!(
        projected
            .reader()
            .files_in_scope(chat, vec![file])
            .await
            .unwrap()
            .contains_key(&file)
    );
    close_sqlite(record, projected).await;
    assert_eq!(sqlite_dump(&pool).await, expected_dump);
    pool.close().await;
}

#[tokio::test]
async fn sqlite_resumable_rebuild_keeps_deleted_bot_workspace_tombstones() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let computer = Id::new();
    let scout = Id::new();
    let messenger = Id::new();
    let scout_chat = Id::new();
    let chat = Id::new();
    let mut drafts = vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/recovery-workspace",
                "name": "Laptop",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": scout,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": scout_chat,
                "workspace_dir": "Scout",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": messenger,
                "owner": owner,
                "name": "Messenger",
                "computer": computer,
                "chat": chat,
                "workspace_dir": "Messenger",
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": scout_chat, "owner": owner, "bot": scout}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": messenger}),
        ),
        EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner),
            json!({"bot": scout, "deleted_by": owner, "groups": []}),
        ),
    ];
    // Exceed REBUILD_PAGE_SIZE (256) so the rebuild stops between batches.
    for i in 0..270 {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": Id::new(),
                "chat": chat,
                "text": format!("message-{i}"),
            }),
        ));
    }
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:tombstone-rebuild".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let total_seq = projected.last_seq().await.unwrap();
    assert!(
        total_seq.as_i64() > 256,
        "the corpus must span more than one rebuild batch"
    );
    let expected_state = projected.shared_state().read().unwrap().clone();
    assert!(expected_state.used_bot_workspace_dirs.contains("scout"));
    close_sqlite(record, projected).await;

    let pool = sqlite_pool(&directory).await;
    // Rebuild as a record written before the marker existed: the reconstruction
    // has to recover the deleted Bot's tombstone from the events themselves.
    for key in ["projection_seq", "used_bot_workspace_dirs"] {
        sqlx::query("DELETE FROM meta WHERE key = ?")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    }
    // Abort on the 2nd batch's rebuild_cursor checkpoint (> 256) after batch 1
    // commits both its projections and its tombstone marker.
    sqlx::query(
        "CREATE TRIGGER abort_second_batch BEFORE UPDATE ON meta \
         WHEN NEW.key = 'rebuild_cursor' AND CAST(NEW.value AS INTEGER) > 256 \
         BEGIN SELECT RAISE(ABORT, 'injected second-batch failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let record = Arc::new(Store::open(&home).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("failed open released record")
        .close()
        .await
        .unwrap();
    assert_eq!(marker(&pool, "projection_seq").await, None);
    assert_eq!(
        marker(&pool, "rebuild_cursor").await.as_deref(),
        Some("256")
    );
    let checkpoint = marker(&pool, "used_bot_workspace_dirs")
        .await
        .expect("the first batch writes the tombstone marker beside its cursor");
    assert_eq!(
        marker(&pool, "used_bot_workspace_dirs_complete_seq")
            .await
            .as_deref(),
        Some("256"),
        "the checkpoint also records the folder-map completeness watermark"
    );
    assert!(
        checkpoint.contains("scout"),
        "the checkpoint keeps the deleted Bot's folder: {checkpoint}"
    );

    // Drop the fault trigger; resuming from rebuild_cursor must keep the
    // tombstone even though no Bot row for Scout exists in the projections.
    sqlx::query("DROP TRIGGER abort_second_batch")
        .execute(&pool)
        .await
        .unwrap();
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let resumed = projected.shared_state().read().unwrap().clone();
    assert!(
        resumed.used_bot_workspace_dirs.contains("scout"),
        "the resumed rebuild keeps the deleted Bot's folder"
    );
    neha_record::entities::verify_hot_state_parity(&resumed, &expected_state).unwrap();
    assert_eq!(
        marker(&pool, "projection_seq").await.as_deref(),
        Some(total_seq.as_i64().to_string().as_str())
    );
    assert_eq!(marker(&pool, "rebuild_cursor").await, None);
    let final_marker = marker(&pool, "used_bot_workspace_dirs")
        .await
        .expect("the finalized marker");
    assert!(
        final_marker.contains("scout"),
        "the finalized marker keeps the deleted Bot's folder: {final_marker}"
    );
    assert_eq!(
        marker(&pool, "used_bot_workspace_dirs_complete_seq")
            .await
            .as_deref(),
        Some(total_seq.as_i64().to_string().as_str())
    );
    close_sqlite(record, projected).await;

    // A cold reopen after the rebuild keeps the tombstone as well.
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let reopened = projected.shared_state().read().unwrap().clone();
    assert!(reopened.used_bot_workspace_dirs.contains("scout"));
    assert!(reopened.used_bot_workspace_dirs.contains("messenger"));
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[tokio::test]
async fn sqlite_stale_rebuild_checkpoint_restarts_from_events_not_stale_maps() {
    let (directory, db, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let first = Id::new();
    let second = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut drafts = vec![
        joined(owner, "Owner"),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": first,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/recovery-first",
                "name": "First",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": second,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/recovery-second",
                "name": "Second",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": second,
                "chat": chat,
                "workspace_dir": "Scout",
            }),
        ),
        EventDraft::new(
            EventKind::BotMoved,
            Author::User(owner),
            json!({"bot": bot, "from": second, "to": first}),
        ),
        EventDraft::new(
            EventKind::BotMoved,
            Author::User(owner),
            json!({"bot": bot, "from": first, "to": second}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
    ];
    for index in 0..270 {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": Id::new(),
                "chat": chat,
                "text": format!("stale-resume-{index}"),
            }),
        ));
    }
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:stale-resume".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let total_seq = projected.last_seq().await.unwrap();
    close_sqlite(record, projected).await;

    let pool = sqlite_pool(&directory).await;
    for key in [
        "projection_seq",
        "used_bot_workspace_dirs",
        "used_bot_workspace_dirs_by_computer",
        "used_bot_workspace_dir_owners_by_computer",
        "used_bot_workspace_dirs_complete_seq",
    ] {
        sqlx::query("DELETE FROM meta WHERE key = ?")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "CREATE TRIGGER abort_second_batch BEFORE UPDATE ON meta          WHEN NEW.key = 'rebuild_cursor' AND CAST(NEW.value AS INTEGER) > 256          BEGIN SELECT RAISE(ABORT, 'injected second-batch failure'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let record = Arc::new(Store::open(&db).await.unwrap());
    assert!(ProjectedStore::open(record.clone()).await.is_err());
    Arc::try_unwrap(record)
        .ok()
        .expect("failed open released record")
        .close()
        .await
        .unwrap();

    // Simulate an interrupted rebuild checkpoint from a writer that knew no
    // completeness watermark and had lost the former Computer's folder map.
    for key in [
        "used_bot_workspace_dirs_complete_seq",
        "used_bot_workspace_dirs_by_computer",
        "used_bot_workspace_dir_owners_by_computer",
    ] {
        sqlx::query("DELETE FROM meta WHERE key = ?")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        marker(&pool, "rebuild_cursor").await.as_deref(),
        Some("256")
    );
    sqlx::query("DROP TRIGGER abort_second_batch")
        .execute(&pool)
        .await
        .unwrap();

    // The missing watermark must force a replay from seq0. Replaying the
    // moves records the former Computer's reservation; resuming the stale
    // checkpoint would finalize C2-only maps and stamp them complete.
    let record = Arc::new(Store::open(&db).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let state = projected.shared_state().read().unwrap().clone();
    for computer in [first, second] {
        assert!(
            state
                .used_bot_workspace_dirs_by_computer
                .get(&computer)
                .is_some_and(|directories| directories.contains("scout")),
            "replay from seq0 keeps the moved Bot's folder on {computer}"
        );
    }
    assert_eq!(state.workspace_folder_owner(first, "scout"), Some(bot));
    assert_eq!(
        marker(&pool, "used_bot_workspace_dirs_complete_seq")
            .await
            .as_deref(),
        Some(total_seq.as_i64().to_string().as_str())
    );
    close_sqlite(record, projected).await;
    pool.close().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_catch_up_pruned_fail_closed_and_event_batch_guards() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();

    // 1. Verify ACL on both new SECURITY DEFINER batch functions: PUBLIC denied, runtime allowed.
    for sig in crate::postgres::schema::EVENT_DELETE_GUARD_SIGNATURES {
        let grantees: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT CASE WHEN a.grantee = 0 \
                                   THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END \
             FROM pg_catalog.pg_proc p, \
                  pg_catalog.aclexplode(COALESCE(p.proacl, pg_catalog.acldefault('f', p.proowner))) a \
             WHERE p.oid = pg_catalog.to_regprocedure(pg_catalog.quote_ident(current_schema()) || '.' || $1) \
               AND a.privilege_type = 'EXECUTE'",
        )
        .bind(sig)
        .fetch_all(&*pool)
        .await
        .unwrap();
        assert!(
            !grantees.iter().any(|g| g == "PUBLIC"),
            "PUBLIC must not execute {sig}: {grantees:?}"
        );
        assert!(
            grantees.iter().any(|g| g == "neha_runtime"),
            "neha_runtime must execute {sig}: {grantees:?}"
        );
    }

    // 2. Seed a Space with a Page, verify PG rebuild & PG CatchUp preserve page_acls + hot-state parity.
    let space = Id::new();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let page = Id::new();
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-catchup-base".to_owned(),
            vec![
                joined(owner, "PgOwner"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/pg-workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "computer": computer,
                        "name": "helper",
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": chat,
                        "title": "Pg Spec",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let base_seq = projected.last_seq().await.unwrap();
    assert_eq!(base_seq, Seq::from_i64(5).unwrap());
    let expected_base_state = projected.shared_state().read().unwrap().clone();
    let base_page = projected
        .reader()
        .page_by_id(page)
        .await
        .unwrap()
        .expect("page must exist in pages");
    assert!(expected_base_state.can_read_page(
        &base_page.access,
        base_page.owner,
        base_page.chat,
        owner
    ));
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    // 2a. PostgreSQL runtime open refuses a missing marker instead of
    // rebuilding from seq0; the offline migration rebuild remains legal and
    // preserves page ACL reads (via SQL) and hot state parity.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let before = postgres_dump(&pool, space).await;
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let error = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("PG runtime open must refuse a missing projection_seq"),
        Err(error) => error,
    };
    assert!(
        matches!(error, StoreError::Corrupt(ref reason)
            if reason.contains("cannot rebuild projections from seq0 at runtime")
                && reason.contains("projection_seq is missing")),
        "unexpected error: {error}"
    );
    Arc::try_unwrap(record)
        .ok()
        .expect("the failed open released its record")
        .close()
        .await
        .unwrap();
    assert_eq!(
        postgres_dump(&pool, space).await,
        before,
        "a refused open must not clear or rewrite projection rows"
    );
    assert_eq!(postgres_marker(&pool, space, "projection_seq").await, None);

    offline_pg_rebuild(&pool, space).await;
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let rebuilt_page = projected
        .reader()
        .page_by_id(page)
        .await
        .unwrap()
        .expect("PG offline rebuild must preserve pages row");
    {
        let shared = projected.shared_state();
        let rebuilt = shared.read().unwrap();
        assert!(
            rebuilt.can_read_page(
                &rebuilt_page.access,
                rebuilt_page.owner,
                rebuilt_page.chat,
                owner
            ),
            "PG offline rebuild must preserve page readability via SQL pages + Hot memberships"
        );
        neha_record::entities::verify_hot_state_parity(&rebuilt, &expected_base_state).unwrap();
    }
    drop(projected);

    // 2b. Append 2 raw events and restore lagging marker at seq=5 to exercise PG CatchUp.
    let extra = Id::new();
    record
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-catchup-tail".to_owned(),
            vec![joined(extra, "PgTail"), joined(Id::new(), "PgTail2")],
        ))
        .await
        .unwrap();
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    // Restore lagging projection marker at seq=5 (raw append cleared it) with
    // a forward-compatible manifest 33 so the next open enters CatchUp and the
    // catching-up writer resigns the frozen manifest 32.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES \
             ($1, 'projection_seq', '5'), \
             ($1, 'hot_state_manifest_version', $2), \
             ($1, 'max_authority_kind_version', $3) \
            ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .bind("33")
        .bind(neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(
        projected.last_seq().await.unwrap(),
        Seq::from_i64(7).unwrap()
    );
    assert_eq!(
        postgres_marker(&pool, space, "hot_state_manifest_version")
            .await
            .as_deref(),
        Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
    );
    let caught_up_page = projected
        .reader()
        .page_by_id(page)
        .await
        .unwrap()
        .expect("PG CatchUp must preserve pages row");
    {
        let caught_up = projected.shared_state().read().unwrap().clone();
        assert!(caught_up.users.contains_key(&extra));
        assert!(
            caught_up.can_read_page(
                &caught_up_page.access,
                caught_up_page.owner,
                caught_up_page.chat,
                owner
            ),
            "PG CatchUp must preserve page readability via SQL pages + Hot memberships"
        );
        let (replayed, replayed_seq) =
            crate::store::postgres::read_projection_with_cursor(&pool, space)
                .await
                .unwrap();
        assert_eq!(replayed_seq, Seq::from_i64(7).unwrap());
        neha_record::entities::verify_hot_state_parity(&caught_up, &replayed).unwrap();
    }
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    // 3. Exercise neha_prune_space_events guards (scope, positive/NULL args, min_reader_version, last_seq, floor_seq, projection_seq).
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        // Wrong target space_id rejected.
        let wrong_space = Id::new();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_prune_space_events($1, $2, $3)")
                .bind(*wrong_space.as_uuid())
                .bind(2_i64)
                .bind(1_i32)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    for (max_seq, batch_limit) in [
        (None, Some(2_i32)),
        (Some(0_i64), Some(2_i32)),
        (Some(2_i64), None),
        (Some(2_i64), Some(0_i32)),
    ] {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_prune_space_events($1, $2, $3)")
                .bind(*space.as_uuid())
                .bind(max_seq)
                .bind(batch_limit)
                .fetch_one(tx.conn_mut())
                .await
                .is_err(),
            "invalid args ({max_seq:?}, {batch_limit:?}) must be rejected"
        );
        tx.rollback().await.unwrap();
    }
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        // Missing meta.floor_seq rejected before pruning.
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_prune_space_events($1, $2, $3)")
                .bind(*space.as_uuid())
                .bind(2_i64)
                .bind(1_i32)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        // max_seq > space_cursors.last_seq rejected.
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'floor_seq', '99') \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_prune_space_events($1, $2, $3)")
                .bind(*space.as_uuid())
                .bind(99_i64)
                .bind(2_i32)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        // projection_seq < max_seq rejected even when floor_seq >= max_seq.
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES \
             ($1, 'floor_seq', '4'), ($1, 'projection_seq', '2') \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_prune_space_events($1, $2, $3)")
                .bind(*space.as_uuid())
                .bind(4_i64)
                .bind(2_i32)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    // Lowering min_reader_version below 47 makes neha_prune_space_events refuse even with floor_seq set.
    sqlx::query("UPDATE neha_schema SET min_reader_version = 46")
        .execute(&admin)
        .await
        .unwrap();
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'floor_seq', '3') \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_prune_space_events($1, $2, $3)")
                .bind(*space.as_uuid())
                .bind(3_i64)
                .bind(2_i32)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
        .bind(crate::schema::SCHEMA_VERSION)
        .execute(&admin)
        .await
        .unwrap();

    // Now set floor_seq = 3 and prune in two bounded batches (limit = 2 -> deletes 2, then 1, then 0).
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'floor_seq', '3') \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        let batch1: i64 = sqlx::query_scalar("SELECT neha_prune_space_events($1, $2, $3)")
            .bind(*space.as_uuid())
            .bind(3_i64)
            .bind(2_i32)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        let batch2: i64 = sqlx::query_scalar("SELECT neha_prune_space_events($1, $2, $3)")
            .bind(*space.as_uuid())
            .bind(3_i64)
            .bind(2_i32)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        let batch3: i64 = sqlx::query_scalar("SELECT neha_prune_space_events($1, $2, $3)")
            .bind(*space.as_uuid())
            .bind(3_i64)
            .bind(2_i32)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        assert_eq!((batch1, batch2, batch3), (2, 1, 0));
        tx.commit().await.unwrap();
    }

    // verify_space accepts pruned window 4..=7.
    let report = crate::store::postgres::verify_space(&pool, space)
        .await
        .unwrap();
    assert_eq!(report.last_seq, 7);
    assert_eq!(report.floor_seq, 3);
    assert_eq!(report.event_count, 4);
    assert_eq!(report.min_seq, Some(4));
    assert_eq!(report.max_seq, Some(7));
    assert_eq!(report.status, "ok");

    // Deleting projection_seq while floor_seq = 3 must fail closed on PG and keep rows intact.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let err = match ProjectedStore::open(record.clone()).await {
        Ok(_) => panic!("pruned PG Space without projection_seq must fail closed"),
        Err(error) => error,
    };
    assert!(err.to_string().contains("floor_seq=3"), "{err}");
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    // 3b. Exercise verify_database over host_spaces with a healthy Space, an unopened Space,
    // and the corrupted Space: must not short-circuit and must classify unopened as uninitialized.
    let healthy_space = Id::new();
    let unopened_space = Id::new();
    let record = Arc::new(
        Store::open_postgres((*pool).clone(), healthy_space)
            .await
            .unwrap(),
    );
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "recovery:pg-verify-healthy".to_owned(),
            vec![joined(Id::new(), "Healthy")],
        ))
        .await
        .unwrap();
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();
    sqlx::query("CREATE TABLE IF NOT EXISTS host_spaces (id TEXT PRIMARY KEY)")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("GRANT SELECT ON host_spaces TO neha_runtime")
        .execute(&admin)
        .await
        .unwrap();
    for id in [space, healthy_space, unopened_space] {
        sqlx::query("INSERT INTO host_spaces (id) VALUES ($1)")
            .bind(id.to_string())
            .execute(&admin)
            .await
            .unwrap();
    }
    let outcomes = crate::store::postgres::verify_database_on_pool(&pool, None)
        .await
        .unwrap();
    assert_eq!(outcomes.len(), 3);
    let by_id: std::collections::HashMap<Id, _> = outcomes.into_iter().collect();
    assert_eq!(by_id[&healthy_space].as_ref().unwrap().status, "ok");
    assert_eq!(
        by_id[&unopened_space].as_ref().unwrap().status,
        "uninitialized"
    );
    assert!(by_id[&space].is_err());

    // 4. Exercise neha_purge_space_events_batch: rejects wrong scope / non-positive / NULL / non-draining,
    // deletes bounded batches when draining.
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query("UPDATE space_leases SET draining = false WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_purge_space_events_batch($1, $2)")
                .bind(*space.as_uuid())
                .bind(2_i32)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    for (target, limit) in [
        (*Id::new().as_uuid(), Some(2_i32)),
        (*space.as_uuid(), None),
        (*space.as_uuid(), Some(0_i32)),
    ] {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases (space_id, fencing_token, draining) VALUES ($1, 1, true) \
             ON CONFLICT (space_id) DO UPDATE SET draining = true",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        assert!(
            sqlx::query_scalar::<_, i64>("SELECT neha_purge_space_events_batch($1, $2)")
                .bind(target)
                .bind(limit)
                .fetch_one(tx.conn_mut())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases (space_id, fencing_token, draining) VALUES ($1, 1, true) \
             ON CONFLICT (space_id) DO UPDATE SET draining = true",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        let d1: i64 = sqlx::query_scalar("SELECT neha_purge_space_events_batch($1, $2)")
            .bind(*space.as_uuid())
            .bind(2_i32)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        let d2: i64 = sqlx::query_scalar("SELECT neha_purge_space_events_batch($1, $2)")
            .bind(*space.as_uuid())
            .bind(2_i32)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        let d3: i64 = sqlx::query_scalar("SELECT neha_purge_space_events_batch($1, $2)")
            .bind(*space.as_uuid())
            .bind(2_i32)
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        assert_eq!((d1, d2, d3), (2, 2, 0));
        tx.commit().await.unwrap();
    }

    admin.close().await;
    pool.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn sqlite_event_retention_and_commands_ttl_preserve_idempotency_and_active_state() {
    let (directory, home, record, projected) = sqlite_fixture().await;
    let now = Timestamp::now();
    let day_us = 86_400_000_000_i64;
    let old_ts = Timestamp::from_microseconds(now.as_microseconds() - 10 * day_us).unwrap();
    let fresh_ts = Timestamp::from_microseconds(now.as_microseconds() - day_us).unwrap();

    // 1. Append an old command (events 1..=3) whose events will be pruned, plus a fresh command (events 4..=6).
    let old_cmd = Id::new();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let first = projected
        .append(
            AppendRequest::new(
                old_cmd,
                "retention:old-cmd".to_owned(),
                vec![
                    joined(owner, "Alice"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "computer": computer,
                            "name": "helper",
                            "chat": Id::new(),
                        }),
                    ),
                ],
            )
            .with_at(old_ts)
            .with_result(json!({"ok": true, "tag": "old-cmd"})),
        )
        .await
        .unwrap();
    assert_eq!(first.last_seq, Seq::from_i64(3).unwrap());

    let fresh_cmd = Id::new();
    let run_id = Id::new();
    let msg_id = Id::new();
    let run_cmd = Id::new();
    projected
        .append(
            AppendRequest::new(
                fresh_cmd,
                "retention:fresh-cmd".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": msg_id, "chat": chat, "text": "hello"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "chat": chat,
                            "bot": bot,
                            "command": run_cmd,
                            "message": msg_id,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(fresh_ts)
            .with_result(json!({"ok": true, "tag": "fresh"})),
        )
        .await
        .unwrap();

    // 2. retention_days=0 disables events pruning.
    let disabled = projected.prune_events(0, 2, now).await.unwrap();
    assert_eq!(disabled.floor_seq, Seq::ZERO);
    assert_eq!(disabled.deleted_events, 0);

    // 3. Prune with retention_days=7, min_keep_events=3 -> floor_seq advances to 3, deletes seq 1..=3.
    let report = projected.prune_events(7, 3, now).await.unwrap();
    assert_eq!(report.floor_seq, Seq::from_i64(3).unwrap());
    assert_eq!(report.deleted_events, 3);

    // 4. events_from(cursor < floor_seq) returns CursorExpired; events_from(floor_seq) succeeds.
    let expired = record
        .events_from(Seq::from_i64(2).unwrap(), 10)
        .await
        .unwrap_err();
    assert!(
        matches!(
            expired,
            neha_record::store::StoreError::CursorExpired { cursor, floor_seq }
                if cursor == Seq::from_i64(2).unwrap() && floor_seq == Seq::from_i64(3).unwrap()
        ),
        "{expired}"
    );
    let retained = record
        .events_from(Seq::from_i64(3).unwrap(), 10)
        .await
        .unwrap();
    assert_eq!(retained.events.len(), 3);
    assert_eq!(retained.events[0].seq, Seq::from_i64(4).unwrap());

    // 5. Idempotency replay after events 1..=3 are physically gone succeeds from `commands` alone.
    let replayed = projected
        .append(
            AppendRequest::new(
                old_cmd,
                "retention:old-cmd".to_owned(),
                vec![joined(Id::new(), "Dup")],
            )
            .with_result(json!({"ignored": true})),
        )
        .await
        .unwrap();
    assert!(replayed.existing);
    assert!(replayed.events.is_empty());
    assert_eq!(replayed.last_seq, Seq::from_i64(3).unwrap());
    assert_eq!(replayed.result, Some(json!({"ok": true, "tag": "old-cmd"})));
    let conflict = projected
        .append(AppendRequest::new(
            old_cmd,
            "retention:wrong-fp".to_owned(),
            vec![joined(Id::new(), "Dup2")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(
        conflict,
        neha_record::store::StoreError::IdempotencyConflict(id) if id == old_cmd
    ));

    // 6. Simulate crash between TX 1 (`floor_seq` persisted) and TX 2 (residue still in `events`),
    //    then confirm the next prune pass drains the residue cleanly.
    let pool = sqlite_pool(&directory).await;
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (1, 'space_updated', 'authority', 1, ?, '{}', NULL, NULL, '{}')",
    )
    .bind(old_ts.as_microseconds())
    .execute(&pool)
    .await
    .unwrap();
    let drained = projected.prune_events(7, 3, now).await.unwrap();
    assert_eq!(drained.floor_seq, Seq::from_i64(3).unwrap());
    assert_eq!(drained.deleted_events, 1);

    // 7. Exercise commands 7-day TTL exclusions & eligible deletions.
    let old_us = old_ts.as_microseconds();
    let fresh_us = fresh_ts.as_microseconds();
    let cmd_in_flight = Id::new();
    let cmd_internal_null_result = Id::new();
    let cmd_unsettled_running = Id::new();
    let cmd_unsettled_queued = Id::new();
    let cmd_settled_queued = Id::new();
    let cmd_corrupt_json = Id::new();
    let cmd_legacy_pruned = Id::new();
    let cmd_legacy_null_result = Id::new();
    let cmd_legacy_retained = Id::new();

    for (id, last_seq, result, created_at) in [
        (cmd_in_flight, 0_i64, None, old_us),
        (cmd_internal_null_result, 2, None, old_us),
        (
            cmd_unsettled_running,
            0,
            Some(r#"{"status":"running"}"#),
            old_us,
        ),
        (
            cmd_unsettled_queued,
            0,
            Some(r#"{"status":"queued","settled":false}"#),
            old_us,
        ),
        (
            cmd_settled_queued,
            0,
            Some(r#"{"status":"queued","settled":true}"#),
            old_us,
        ),
        (cmd_corrupt_json, 0, Some("not-json-at-all"), old_us),
        (run_cmd, 0, Some(r#"{"ok":true}"#), old_us),
        (cmd_legacy_pruned, 2, Some(r#"{"ok":true}"#), 0),
        (cmd_legacy_null_result, 2, None, 0),
        (cmd_legacy_retained, 5, Some(r#"{"ok":true}"#), 0),
    ] {
        sqlx::query(
            "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result, created_at) \
             VALUES (?, 'fp', ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(last_seq)
        .bind(last_seq)
        .bind(result)
        .bind(created_at)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE commands SET created_at = ? WHERE command_id = ?")
        .bind(fresh_us)
        .bind(fresh_cmd.to_string())
        .execute(&pool)
        .await
        .unwrap();

    let pruned_cmds = projected.prune_expired_commands(7, now).await.unwrap();
    assert_eq!(pruned_cmds, 6);

    let remaining: Vec<String> = sqlx::query_scalar("SELECT command_id FROM commands")
        .fetch_all(&pool)
        .await
        .unwrap();
    for must_keep in [
        fresh_cmd,
        cmd_in_flight,
        cmd_unsettled_running,
        cmd_unsettled_queued,
        run_cmd,
        cmd_legacy_retained,
    ] {
        assert!(
            remaining.iter().any(|id| id == &must_keep.to_string()),
            "protected command {must_keep} was unexpectedly pruned: {remaining:?}"
        );
    }
    for must_drop in [
        old_cmd,
        cmd_internal_null_result,
        cmd_settled_queued,
        cmd_corrupt_json,
        cmd_legacy_pruned,
        cmd_legacy_null_result,
    ] {
        assert!(
            !remaining.iter().any(|id| id == &must_drop.to_string()),
            "expired command {must_drop} should have been pruned"
        );
    }

    close_sqlite(record, projected).await;
    let verified = crate::store::sqlite::verify_database(&home).await.unwrap();
    assert_eq!(verified.floor_seq, 3);
    assert_eq!(verified.event_count, 3);
    assert_eq!(verified.status, "ok");
    pool.close().await;
}

#[tokio::test]
async fn sqlite_event_retention_respects_non_monotonic_timestamps() {
    let directory = tempdir().unwrap();
    let home = directory.path().join("space.db");
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();

    let now = Timestamp::now();
    let day_us = 86_400_000_000_i64;
    let cutoff_ts = Timestamp::from_microseconds(now.as_microseconds() - 7 * day_us).unwrap();
    let old_ts = Timestamp::from_microseconds(now.as_microseconds() - 10 * day_us).unwrap();
    let fresh_ts = Timestamp::from_microseconds(now.as_microseconds() - day_us).unwrap();

    // seq 1: old, seq 2: at exact cutoff boundary (must be retained),
    // seq 3: out-of-order older timestamp, seq 4: fresh.
    for (idx, ts) in [old_ts, cutoff_ts, old_ts, fresh_ts]
        .into_iter()
        .enumerate()
    {
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("non-mono:{idx}"),
                    vec![joined(Id::new(), &format!("User{idx}"))],
                )
                .with_at(ts),
            )
            .await
            .unwrap();
    }

    let report = projected.prune_events(7, 1, now).await.unwrap();
    assert_eq!(
        report.floor_seq,
        Seq::from_i64(1).unwrap(),
        "must stop before the earliest fresh event (seq 2) even when seq 3 has an older timestamp"
    );
    assert_eq!(report.deleted_events, 1);

    let remaining = record
        .events_from(Seq::from_i64(1).unwrap(), 10)
        .await
        .unwrap();
    let seqs: Vec<i64> = remaining.events.iter().map(|e| e.seq.as_i64()).collect();
    assert_eq!(seqs, vec![2, 3, 4]);

    // Prove strict non-monotonicity: seq=1 is strictly newer than seq=3 (both
    // >= cutoff) while seq=2 is old (< cutoff). The old `MIN(seq) WHERE at =
    // min_recent_at` query picked seq=3 and wrongly pruned seq=1; floor_seq must
    // stay 0 and preserve all 3 rows.
    let older_fresh_ts = Timestamp::from_microseconds(now.as_microseconds() - 2 * day_us).unwrap();
    let dir_zero = tempdir().unwrap();
    let home_zero = dir_zero.path().join("space.db");
    let rec_zero = Arc::new(Store::open(&home_zero).await.unwrap());
    let proj_zero = ProjectedStore::open(rec_zero.clone()).await.unwrap();
    for (idx, ts) in [fresh_ts, old_ts, older_fresh_ts].into_iter().enumerate() {
        proj_zero
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("non-mono-zero:{idx}"),
                    vec![joined(Id::new(), &format!("Zero{idx}"))],
                )
                .with_at(ts),
            )
            .await
            .unwrap();
    }
    let zero_report = proj_zero.prune_events(7, 1, now).await.unwrap();
    assert_eq!(zero_report.floor_seq, Seq::ZERO);
    assert_eq!(zero_report.deleted_events, 0);
    assert_eq!(
        rec_zero
            .events_from(Seq::ZERO, 10)
            .await
            .unwrap()
            .events
            .len(),
        3
    );

    // Prove multi-step convergence across > PRUNE_FLOOR_STEP (5,000) rows.
    let dir_multi = tempdir().unwrap();
    let home_multi = dir_multi.path().join("space.db");
    let rec_multi = Arc::new(Store::open(&home_multi).await.unwrap());
    let proj_multi = ProjectedStore::open(rec_multi.clone()).await.unwrap();
    let seed_user = Id::new();
    proj_multi
        .append(
            AppendRequest::new(
                Id::new(),
                "multi-step:seed".to_owned(),
                vec![joined(seed_user, "Seed")],
            )
            .with_at(old_ts),
        )
        .await
        .unwrap();
    close_sqlite(rec_multi, proj_multi).await;
    {
        let pool_multi = sqlite_pool(&dir_multi).await;
        let author_json = serde_json::to_string(&Author::User(seed_user)).unwrap();
        sqlx::query(
            "WITH RECURSIVE seqs(n) AS ( \
               VALUES(2) UNION ALL SELECT n + 1 FROM seqs WHERE n < 5106 \
             ) \
             INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
             SELECT n, ?1, 'authority', 1, \
                    CASE WHEN n <= 5101 THEN ?2 ELSE ?3 END, \
                    ?4, NULL, NULL, ?5 \
             FROM seqs",
        )
        .bind(EventKind::SpaceUpdated.as_str())
        .bind(old_ts.as_microseconds())
        .bind(fresh_ts.as_microseconds())
        .bind(&author_json)
        .bind(r#"{"welcome_bot":true}"#)
        .execute(&pool_multi)
        .await
        .unwrap();
        sqlx::query("UPDATE meta SET value = '5106' WHERE key IN ('last_seq', 'projection_seq')")
            .execute(&pool_multi)
            .await
            .unwrap();
        pool_multi.close().await;
    }
    let rec_multi = Arc::new(Store::open(&home_multi).await.unwrap());
    let proj_multi = ProjectedStore::open(rec_multi.clone()).await.unwrap();
    let multi_report = proj_multi.prune_events(7, 2, now).await.unwrap();
    assert_eq!(multi_report.floor_seq, Seq::from_i64(5101).unwrap());
    assert_eq!(multi_report.deleted_events, 5101);
    let tail = rec_multi
        .events_from(Seq::from_i64(5101).unwrap(), 10)
        .await
        .unwrap();
    let tail_seqs: Vec<i64> = tail.events.iter().map(|e| e.seq.as_i64()).collect();
    assert_eq!(tail_seqs, vec![5102, 5103, 5104, 5105, 5106]);

    close_sqlite(rec_multi, proj_multi).await;
    close_sqlite(rec_zero, proj_zero).await;
    close_sqlite(record, projected).await;
}

fn orphan_quiet_standing_drafts(sched: Timestamp, quiet_count: usize) -> Vec<EventDraft> {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let root_msg = Id::new();
    let mut drafts = Vec::with_capacity(7 + quiet_count * 3);
    drafts.extend([
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Owner", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot": bot, "owner": owner, "name": "Watcher", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": root_msg, "chat": chat, "text": "watch"}),
        ),
        EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "Watch",
                "trigger": {"kind": "watch", "command": "echo ok", "every_seconds": 300},
                "prompt": "Check",
                "time_zone": "UTC",
            }),
        )
        .acting(owner),
    ]);
    for idx in 0..quiet_count {
        let run = Id::new();
        let run_cmd = Id::new();
        let at = Timestamp::from_microseconds(sched.as_microseconds() + (idx as i64) * 300_000_000)
            .unwrap();
        drafts.push(
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": run_cmd,
                    "message": root_msg,
                    "origin": "standing_work",
                    "standing_work": work,
                    "quiet": true,
                    "standing_command": "echo ok",
                    "standing_interval": 300,
                    "standing_generation": 0,
                    "standing_scheduled_at": at,
                    "standing_manual": false,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({"run": run, "chat": chat, "bot": bot, "command": run_cmd, "message": root_msg}),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
            )
            .acting(owner),
        );
    }
    drafts.push(
        EventDraft::new(
            EventKind::StandingWorkRemoved,
            Author::Bot(bot),
            json!({"work": work}),
        )
        .acting(owner),
    );
    drafts
}

#[tokio::test]
async fn sqlite_cold_reopen_survives_orphaned_quiet_standing_runs_after_work_removal() {
    let directory = tempdir().unwrap();
    let home = directory.path().join("space.db");
    let record = Arc::new(Store::open(&home).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();

    let sched = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    // Seed 270 (> MAX_ORPHAN_QUIET_OCCURRENCES = 256) quiet runs before removing
    // the Standing Work so reverting the P0 fix deterministically fails reopen.
    projected
        .append(
            AppendRequest::new(
                Id::new(),
                "orphan-quiet:setup".to_owned(),
                orphan_quiet_standing_drafts(sched, 270),
            )
            .with_at(sched),
        )
        .await
        .unwrap();
    close_sqlite(record, projected).await;

    let reopened_record = Arc::new(Store::open(&home).await.unwrap());
    let reopened = ProjectedStore::open(reopened_record.clone()).await.expect(
        "cold reopen must succeed even when >256 quiet runs remain after StandingWorkRemoved",
    );
    assert!(
        reopened
            .shared_state()
            .read()
            .unwrap()
            .standing_work
            .is_empty()
    );
    assert_eq!(reopened.wakeup().orphan_quiet_count(), 0);
    close_sqlite(reopened_record, reopened).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_non_monotonic_prune_and_orphan_quiet_cold_reopen() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let now = Timestamp::now();
    let day_us = 86_400_000_000_i64;
    let old_ts = Timestamp::from_microseconds(now.as_microseconds() - 10 * day_us).unwrap();
    let older_fresh_ts = Timestamp::from_microseconds(now.as_microseconds() - 2 * day_us).unwrap();
    let fresh_ts = Timestamp::from_microseconds(now.as_microseconds() - day_us).unwrap();

    // 1. Strict non-monotonic timestamps: seq=1 newer fresh, seq=2 old, seq=3
    //    older fresh (cutoff <= seq3 < seq1) -> floor_seq must stay 0.
    let space_prune = Id::new();
    let rec = Arc::new(
        Store::open_postgres((*pool).clone(), space_prune)
            .await
            .unwrap(),
    );
    let proj = ProjectedStore::open(rec.clone()).await.unwrap();
    for (idx, ts) in [fresh_ts, old_ts, older_fresh_ts].into_iter().enumerate() {
        proj.append(
            AppendRequest::new(
                Id::new(),
                format!("pg-non-mono:{idx}"),
                vec![joined(Id::new(), &format!("PgMono{idx}"))],
            )
            .with_at(ts),
        )
        .await
        .unwrap();
    }
    let report = proj.prune_events(7, 1, now).await.unwrap();
    assert_eq!(report.floor_seq, Seq::ZERO);
    assert_eq!(report.deleted_events, 0);
    assert_eq!(
        rec.events_from(Seq::ZERO, 10).await.unwrap().events.len(),
        3
    );
    drop(proj);
    Arc::try_unwrap(rec)
        .ok()
        .expect("record is no longer shared")
        .close()
        .await
        .unwrap();

    // 2. 270 (> MAX_ORPHAN_QUIET_OCCURRENCES = 256) orphaned quiet runs after
    //    StandingWorkRemoved survive cold reopen on PostgreSQL.
    let space_quiet = Id::new();
    let rec_q = Arc::new(
        Store::open_postgres((*pool).clone(), space_quiet)
            .await
            .unwrap(),
    );
    let proj_q = ProjectedStore::open(rec_q.clone()).await.unwrap();
    let sched = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    proj_q
        .append(
            AppendRequest::new(
                Id::new(),
                "pg-orphan-quiet".to_owned(),
                orphan_quiet_standing_drafts(sched, 270),
            )
            .with_at(sched),
        )
        .await
        .unwrap();
    drop(proj_q);
    Arc::try_unwrap(rec_q)
        .ok()
        .expect("record is no longer shared")
        .close()
        .await
        .unwrap();

    let reopened_rec = Arc::new(
        Store::open_postgres((*pool).clone(), space_quiet)
            .await
            .unwrap(),
    );
    let reopened = ProjectedStore::open(reopened_rec.clone()).await.expect(
        "PG cold reopen must succeed after >256 quiet runs remain for removed Standing Work",
    );
    assert!(
        reopened
            .shared_state()
            .read()
            .unwrap()
            .standing_work
            .is_empty()
    );
    assert_eq!(reopened.wakeup().orphan_quiet_count(), 0);
    drop(reopened);
    Arc::try_unwrap(reopened_rec)
        .ok()
        .expect("record is no longer shared")
        .close()
        .await
        .unwrap();

    pool.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_event_retention_commands_ttl_and_batched_cold_purge() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();

    let space = Id::new();
    let now = Timestamp::now();
    let day_us = 86_400_000_000_i64;
    let old_ts = Timestamp::from_microseconds(now.as_microseconds() - 10 * day_us).unwrap();
    let fresh_ts = Timestamp::from_microseconds(now.as_microseconds() - day_us).unwrap();

    let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    let old_cmd = Id::new();
    let fresh_cmd = Id::new();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run_id = Id::new();
    let msg_id = Id::new();
    let pg_run_cmd = Id::new();
    projected
        .append(
            AppendRequest::new(
                old_cmd,
                "pg-ret:old".to_owned(),
                vec![
                    joined(owner, "PgAlice"),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "computer": computer,
                            "name": "pg-helper",
                            "chat": Id::new(),
                        }),
                    ),
                ],
            )
            .with_at(old_ts)
            .with_result(json!({"ok": true})),
        )
        .await
        .unwrap();
    projected
        .append(
            AppendRequest::new(
                fresh_cmd,
                "pg-ret:fresh".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": msg_id, "chat": chat, "text": "hello"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "chat": chat,
                            "bot": bot,
                            "command": pg_run_cmd,
                            "message": msg_id,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(fresh_ts)
            .with_result(json!({"ok": true})),
        )
        .await
        .unwrap();

    // 2. Bounded event retention prunes expired events at the current schema.
    let pruned = projected.prune_events(7, 3, now).await.unwrap();
    assert_eq!(pruned.floor_seq, Seq::from_i64(3).unwrap());
    assert_eq!(pruned.deleted_events, 3);

    // Cursor < floor_seq returns CursorExpired; idempotent replay after pruning succeeds.
    assert!(matches!(
        record.events_from(Seq::from_i64(2).unwrap(), 10).await,
        Err(neha_record::store::StoreError::CursorExpired { .. })
    ));
    let replay = projected
        .append(AppendRequest::new(
            old_cmd,
            "pg-ret:old".to_owned(),
            vec![joined(Id::new(), "Dup")],
        ))
        .await
        .unwrap();
    assert!(replay.existing);
    assert!(replay.events.is_empty());
    assert_eq!(replay.last_seq, Seq::from_i64(3).unwrap());
    assert_eq!(replay.result, Some(json!({"ok": true})));

    // 3. Commands TTL pruning respects PG exclusions + pg_input_is_valid.
    let cmd_in_flight = Id::new();
    let cmd_internal_null_result = Id::new();
    let cmd_unsettled = Id::new();
    let cmd_corrupt_json = Id::new();
    let cmd_settled_queued = Id::new();
    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        for (id, last_seq, result) in [
            (cmd_in_flight, 0_i64, None),
            (cmd_internal_null_result, 2, None),
            (cmd_unsettled, 0, Some(r#"{"status":"running"}"#)),
            (cmd_corrupt_json, 0, Some("not-json")),
            (
                cmd_settled_queued,
                0,
                Some(r#"{"status":"queued","settled":true}"#),
            ),
            (pg_run_cmd, 0, Some(r#"{"ok":true}"#)),
        ] {
            sqlx::query(
                "INSERT INTO commands (space_id, command_id, fingerprint, first_seq, last_seq, result, created_at) \
                 VALUES ($1, $2, 'fp', $3, $3, $4, $5)",
            )
            .bind(*space.as_uuid())
            .bind(id.to_string())
            .bind(last_seq)
            .bind(result)
            .bind(old_ts.as_microseconds())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }
    let deleted_cmds = projected.prune_expired_commands(7, now).await.unwrap();
    assert_eq!(deleted_cmds, 4);
    let remaining_pg: Vec<String> = {
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT command_id FROM commands WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        rows
    };
    for must_keep in [fresh_cmd, cmd_in_flight, cmd_unsettled, pg_run_cmd] {
        assert!(
            remaining_pg.iter().any(|id| id == &must_keep.to_string()),
            "protected PG command {must_keep} was unexpectedly pruned: {remaining_pg:?}"
        );
    }
    for must_drop in [
        old_cmd,
        cmd_internal_null_result,
        cmd_corrupt_json,
        cmd_settled_queued,
    ] {
        assert!(
            !remaining_pg.iter().any(|id| id == &must_drop.to_string()),
            "expired PG command {must_drop} should have been pruned"
        );
    }
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    // 4. Batched cold-Space purge over >5,000 events (multi-batch) preserves fencing tombstone & is retry-idempotent.
    let purge_space = Id::new();
    let record = Arc::new(
        Store::open_postgres((*pool).clone(), purge_space)
            .await
            .unwrap(),
    );
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "pg-purge:seed".to_owned(),
            vec![joined(Id::new(), "Seed")],
        ))
        .await
        .unwrap();
    drop(projected);
    assert!(matches!(
        crate::store::postgres::purge(&pool, purge_space).await,
        Err(crate::store::SqlError::AlreadyOwned)
    ));
    Arc::try_unwrap(record)
        .ok()
        .expect("record released")
        .close()
        .await
        .unwrap();

    {
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&admin, purge_space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO events (space_id, seq, kind, class, version, at, author, acting, command, data) \
             SELECT $1, g, 'space_updated', 'authority', 1, 0, '{}', NULL, NULL, '{}' \
             FROM generate_series(2, 5201) AS g",
        )
        .bind(*purge_space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query("UPDATE space_cursors SET last_seq = 5201 WHERE space_id = $1")
            .bind(*purge_space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let token_before: i64 =
        sqlx::query_scalar("SELECT fencing_token FROM space_leases WHERE space_id = $1")
            .bind(*purge_space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();

    crate::store::postgres::purge(&pool, purge_space)
        .await
        .unwrap();

    let remaining_events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*purge_space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    let remaining_meta: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM meta WHERE space_id = $1")
        .bind(*purge_space.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
    let remaining_cursors: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_cursors WHERE space_id = $1")
            .bind(*purge_space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(
        (remaining_events, remaining_meta, remaining_cursors),
        (0, 0, 0)
    );

    let tombstone: (Option<uuid::Uuid>, i64, bool) = sqlx::query_as(
        "SELECT owner_pod_id, fencing_token, draining FROM space_leases WHERE space_id = $1",
    )
    .bind(*purge_space.as_uuid())
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(tombstone, (None, token_before + 1, true));

    crate::store::postgres::purge(&pool, purge_space)
        .await
        .unwrap();
    let token_after_retry: i64 =
        sqlx::query_scalar("SELECT fencing_token FROM space_leases WHERE space_id = $1")
            .bind(*purge_space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(token_after_retry, token_before + 2);

    admin.close().await;
    pool.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn sqlite_v50_cold_reopen_keeps_six_large_collections_evicted_and_preserves_wakeup_and_grants()
 {
    let (_directory, home, record, projected) = sqlite_fixture().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let task = Id::new();
    let page = Id::new();
    let memory = Id::new();
    let entry = Id::new();
    let granted_entry = Id::new();
    let approval_run = Id::new();
    let vault_run = Id::new();
    let grant_run = Id::new();
    let denied_run = Id::new();
    let approval = Id::new();
    let denied_approval = Id::new();
    let vault_req = Id::new();
    let grant_req = Id::new();
    let approval_exp = Timestamp::from_microseconds(1_800_000_000_000_000).unwrap();
    let vault_exp = Timestamp::from_microseconds(1_900_000_000_000_000).unwrap();

    projected
        .append(AppendRequest::new(
            Id::new(),
            "v50:cold-open-corpus".to_owned(),
            vec![
                joined(owner, "Ada"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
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
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Ops"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": root_msg, "chat": group, "text": "ship"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": root_msg,
                        "owner": owner,
                        "assignee": bot,
                        "tags": ["v50"],
                        "needs": [],
                        "state": "ready",
                    }),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": chat,
                        "title": "Runbook",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MemoryAdded,
                    Author::Bot(bot),
                    json!({
                        "memory": memory,
                        "bot": bot,
                        "kind": "note",
                        "scope": "owner",
                        "scope_id": null,
                        "author": bot,
                        "author_bot": true,
                        "acting": owner,
                        "source": approval_run,
                        "source_kind": "run",
                        "text": "persist in SQL",
                        "replaces": [],
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": entry,
                        "owner": owner,
                        "kind": "secret",
                        "name": "used-key",
                        "label": "Used",
                        "hint": "Used on computer",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(bot),
                    json!({"entry": entry, "bot": bot, "computer": computer}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRemoved,
                    Author::User(owner),
                    json!({"entry": entry}),
                ),
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": granted_entry,
                        "owner": owner,
                        "kind": "secret",
                        "name": "grant-key",
                        "label": "Grant",
                        "hint": "One-off grant",
                        "bots": {"chosen": []},
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": approval_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": approval_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": approval_run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "c1",
                        "tool": "shell",
                        "arguments": {"command": "echo hi"},
                        "summary": "echo hi",
                        "reason": "rule",
                        "expires_at": approval_exp,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": vault_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": vault_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": vault_req,
                        "run": vault_run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "index": 0,
                        "step": 1,
                        "call": "c2",
                        "kind": "secret",
                        "name": "pending-key",
                        "label": "Pending",
                        "purpose": "test",
                        "replace": null,
                        "expires_at": vault_exp,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": grant_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": grant_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": grant_req,
                        "run": grant_run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "index": 0,
                        "step": 1,
                        "call": "c3",
                        "kind": "secret",
                        "name": "grant-key",
                        "label": "Grant",
                        "purpose": "test",
                        "replace": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequestGranted,
                    Author::User(owner),
                    json!({
                        "request": grant_req,
                        "run": grant_run,
                        "entry": granted_entry,
                        "bot": bot,
                        "persistent": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": denied_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": denied_run, "chat": chat, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": denied_approval,
                        "run": denied_run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "c4",
                        "tool": "shell",
                        "arguments": {"command": "rm -rf /"},
                        "summary": "rm -rf /",
                        "reason": "rule",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    json!({
                        "approval": denied_approval,
                        "run": denied_run,
                        "allow": false,
                        "lasting": false,
                        "user": owner,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    close_sqlite(record, projected).await;

    let record = Arc::new(Store::open(&home).await.unwrap());
    let metadata = record.projection_metadata().await.unwrap();
    assert_eq!(
        metadata.trust(crate::schema::build_schema_version()),
        neha_record::projection::ProjectionTrust::Trusted
    );
    let reopened = ProjectedStore::open(record.clone()).await.unwrap();
    {
        let shared = reopened.shared_state();
        let hot = shared.read().unwrap();
        assert!(
            hot.vault_run_grants.contains(&(grant_run, granted_entry)),
            "active Run one-off Vault grant must hydrate into Hot State"
        );
    }
    {
        let shared = reopened.shared_state();
        let hot = shared.read().unwrap();
        let wakeup = reopened.wakeup();
        assert_eq!(
            wakeup.next_wakeup_at(&*hot, Timestamp::UNIX_EPOCH),
            Some(approval_exp),
            "WakeupState must preserve pending Approval expiry"
        );
        assert!(
            wakeup.has_passivation_blocking_runs(&hot, approval_exp),
            "due pending Approval expiry blocks passivation"
        );
    }
    // Expiring the Approval must leave the VaultRequest expiry next in WakeupState.
    reopened
        .append(AppendRequest::new(
            Id::new(),
            "v50:expire-approval".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ApprovalExpired,
                    Author::Bot(bot),
                    json!({"approval": approval, "run": approval_run}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    {
        let shared = reopened.shared_state();
        let hot = shared.read().unwrap();
        assert_eq!(
            reopened
                .wakeup()
                .next_wakeup_at(&*hot, Timestamp::UNIX_EPOCH),
            Some(vault_exp),
            "WakeupState must preserve pending VaultRequest expiry"
        );
    }
    {
        let shared = reopened.shared_state();
        let hot = shared.read().unwrap();
        assert_eq!(
            hot.runs[&denied_run].status,
            neha_record::state::RunStatus::Running
        );
        assert!(
            hot.was_denied_in_run(denied_run, "shell", None, &json!({"command": "rm -rf /"})),
            "denied call key survives cold reopen even with Hot state.approvals evicted"
        );
    }
    assert!(reopened.denied_waiting_runs().unwrap().is_empty());
    assert!(reopened.reader().task_by_id(task).await.unwrap().is_some());
    assert!(
        reopened
            .reader()
            .approval_by_id(approval)
            .await
            .unwrap()
            .is_some()
    );
    assert!(reopened.reader().page_by_id(page).await.unwrap().is_some());
    assert_eq!(
        reopened
            .reader()
            .bot_memories(bot, true)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        reopened
            .reader()
            .vault_request(vault_req)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        reopened
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .unwrap(),
        vec![entry],
        "vault_uses survives VaultRemoved for shared-Computer redaction"
    );
    close_sqlite(record, reopened).await;
}

#[tokio::test]
async fn sqlite_vault_answered_in_same_batch_as_sibling_vault_requested_updates_sql_and_wakeup() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("record.sqlite");
    let record = Arc::new(Store::open(&db_path).await.unwrap());
    let projected = ProjectedStore::open(record.clone()).await.unwrap();

    let (owner, computer, bot, chat, msg, run) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let (req1, req2) = (Id::new(), Id::new());
    let exp1 = Timestamp::from_microseconds(10_000_000).unwrap();
    let exp2 = Timestamp::from_microseconds(20_000_000).unwrap();

    // Batch 1: commit req1 (call "c1"); post-commit eviction removes it from Hot State.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "v50:vault-batch-1".to_owned(),
            vec![
                joined(owner, "Owner"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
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
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": msg, "chat": chat, "text": "go"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": msg}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": req1,
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "c1",
                        "kind": "secret",
                        "name": "k1",
                        "label": "K1",
                        "purpose": "first call",
                        "expires_at": exp1,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    // Hot State structurally carries no Vault requests after commit; the
    // SQL row is authoritative.
    assert!(
        projected
            .reader()
            .vault_request(req1)
            .await
            .unwrap()
            .is_some(),
        "req1 must be readable from SQL vault_requests"
    );

    // Batch 2: decline req1 so the Run returns to Running; post-commit eviction
    // removes req1 from Hot State so Batch 3 must cold-read req1 from SQL.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "v50:vault-batch-2-decline".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::VaultDeclined,
                    Author::User(owner),
                    json!({
                        "request": req1,
                        "run": run,
                        "user": owner,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    // Hot State structurally carries no Vault requests after commit; the
    // declined request remains authoritative in SQL.
    assert!(
        projected
            .reader()
            .vault_request(req1)
            .await
            .unwrap()
            .is_some_and(|view| view.declined),
        "req1 must stay declined in SQL after VaultDeclined commit"
    );

    // Batch 3: request sibling req2 (call "c2") AND answer earlier-batch req1 (call "c1")
    // in the same commit batch.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "v50:vault-batch-3".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": req2,
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 1,
                        "call": "c2",
                        "kind": "secret",
                        "name": "k2",
                        "label": "K2",
                        "purpose": "second call",
                        "expires_at": exp2,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultAnswered,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "call": "c1",
                        "answer": "done",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    let loaded_req1 = projected
        .reader()
        .vault_request(req1)
        .await
        .unwrap()
        .expect("req1 must remain in SQL vault_requests");
    assert!(
        loaded_req1.answered,
        "VaultAnswered for earlier-batch call c1 must mark req1.answered = true in SQL"
    );
    let shared = projected.shared_state();
    let hot = shared.read().unwrap();
    assert_eq!(
        projected
            .wakeup()
            .next_wakeup_at(&*hot, Timestamp::UNIX_EPOCH),
        Some(exp2),
        "WakeupState must clear req1's earlier expiry and advance to req2's expiry"
    );
}
