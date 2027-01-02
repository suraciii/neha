//! Import tests for the `neha-space-export/1` archive.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use neha::id::Id;
use neha::role::Role;
use neha::seq::Seq;
use neha_record_sql::store::Store;
use neha_space::plugins;
use neha_space::transfer::format::{
    ArchiveWriter, BlobKind, EXPORT_FORMAT, EXPORT_TABLES, ExportBlob, ExportManifest, ExportMeta,
    ExportSource, ExportTable, MAX_IMPORT_ACCOUNTS, MAX_IMPORT_SPACE_USERS, blob_archive_path,
    content_blob_path, plugin_blob_path, sha256_hex, table_archive_path,
};
use neha_space::transfer::{TransferError, cleanup_sqlite_space_dir, import_sqlite_archive};
use serde_json::{Map, Value, json};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection as _, Row as _, SqliteConnection};
use tempfile::TempDir;

const CONTENT_BYTES: &[u8] = b"hello attachment";
const SKILL_SCRIPT_BYTES: &[u8] = b"echo skill script";
const SKILL_REF_BYTES: &[u8] = b"skill reference";
const SKILL_ASSET_BYTES: &[u8] = b"skill asset";

type ComputerRow = (String, String, String, Option<String>, String, String, i64);
type RunReferenceRow = (Option<String>, Option<String>, Option<String>, String);
type ActionReferenceRow = (Option<String>, Option<String>, Option<String>);
type RuleRow = (String, Option<String>, Option<String>, Option<String>);
type ChatWorkPlanRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
);
type RunActionRow = (
    i64,
    String,
    String,
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
);
const PAGE_BYTES: &[u8] = b"<h1>Report</h1>";

#[derive(Clone)]
struct TestSchema {
    columns: HashMap<String, Vec<(String, bool, String)>>,
}

impl TestSchema {
    fn row(&self, table: &str, overrides: Value) -> Value {
        let mut overrides = overrides.as_object().unwrap().clone();
        let columns = self.columns.get(table).unwrap();
        let mut row = Map::new();
        for (name, notnull, declared) in columns {
            if let Some(value) = overrides.remove(name) {
                row.insert(name.clone(), value);
                continue;
            }
            let value = if *notnull {
                if declared.to_ascii_uppercase().contains("INT") {
                    json!(0)
                } else {
                    json!("")
                }
            } else {
                Value::Null
            };
            row.insert(name.clone(), value);
        }
        assert!(
            overrides.is_empty(),
            "unknown columns for {table}: {overrides:?}"
        );
        Value::Object(row)
    }
}

async fn test_schema() -> TestSchema {
    let dir = tempfile::tempdir().unwrap();
    let home = neha_space::Home::open(dir.path()).unwrap();
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home.db_path())
            .create_if_missing(true),
    )
    .await
    .unwrap();
    neha_record_sql::schema::migrate(&mut conn).await.unwrap();
    let mut columns = HashMap::new();
    for table in EXPORT_TABLES {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA table_info(\"{table}\")"
        )))
        .fetch_all(&mut conn)
        .await
        .unwrap();
        let mut table_columns = Vec::new();
        for row in rows {
            table_columns.push((
                row.try_get::<String, _>("name").unwrap(),
                row.try_get::<i64, _>("notnull").unwrap() != 0,
                row.try_get::<String, _>("type").unwrap(),
            ));
        }
        columns.insert((*table).to_owned(), table_columns);
    }
    conn.close().await.unwrap();
    TestSchema { columns }
}

fn id(n: u128) -> Id {
    format!("01890000-0000-7000-8000-{n:012x}").parse().unwrap()
}

#[derive(Clone)]
struct Ids {
    source_space: Id,
    owner: Id,
    member: Id,
    bot_owner: Id,
    bot_member: Id,
    chat_owner: Id,
    chat_member: Id,
    old_local: Id,
    old_ssh: Id,
    msg_owner: Id,
    msg_member: Id,
    file: Id,
    page: Id,
    board: Id,
    group: Id,
    memory: Id,
    vault_entry: Id,
    plugin_row: Id,
    work: Id,
    active_run: Id,
    question: Id,
    run_action: Id,
    task: Id,
    thread: Id,
    skill: Id,
    approval: Id,
    rule_computer: Id,
    rule_home: Id,
}

impl Ids {
    fn fixed() -> Self {
        Self {
            source_space: id(1),
            owner: id(10),
            member: id(11),
            bot_owner: id(20),
            bot_member: id(21),
            chat_owner: id(30),
            chat_member: id(31),
            old_local: id(40),
            old_ssh: id(41),
            msg_owner: id(50),
            msg_member: id(51),
            file: id(60),
            page: id(61),
            board: id(70),
            group: id(71),
            memory: id(80),
            vault_entry: id(81),
            plugin_row: id(90),
            work: id(91),
            active_run: id(95),
            question: id(96),
            run_action: id(97),
            task: id(98),
            thread: id(99),
            skill: id(83),
            approval: id(84),
            rule_computer: id(85),
            rule_home: id(86),
        }
    }
}

#[derive(Clone)]
struct Fixture {
    schema: TestSchema,
    ids: Ids,
    rows: HashMap<&'static str, Vec<Value>>,
    blobs: Vec<(String, Vec<u8>)>,
    content_sha: String,
    page_sha: String,
    skill_script_sha: String,
    skill_ref_sha: String,
    skill_asset_sha: String,
    plugin_digest: String,
    plugin_archive: Vec<u8>,
}

impl Fixture {
    fn row_count(&self) -> u64 {
        self.rows.values().map(|rows| rows.len() as u64).sum()
    }

    fn push_row(&mut self, table: &'static str, overrides: Value) {
        let row = self.schema.row(table, overrides);
        self.rows.entry(table).or_default().push(row);
    }
}

async fn fixture() -> Fixture {
    let schema = test_schema().await;
    let ids = Ids::fixed();
    let mut plugin_files = BTreeMap::new();
    plugin_files.insert("neha-package.json".to_owned(), b"{}".to_vec());
    let plugin_digest = plugins::digest(&plugin_files);
    let plugin_archive = plugins::encode_stored_archive(&plugin_files).unwrap();
    let content_sha = sha256_hex(CONTENT_BYTES);
    let page_sha = sha256_hex(PAGE_BYTES);
    let skill_script_sha = sha256_hex(SKILL_SCRIPT_BYTES);
    let skill_ref_sha = sha256_hex(SKILL_REF_BYTES);
    let skill_asset_sha = sha256_hex(SKILL_ASSET_BYTES);
    let mut fixture = Fixture {
        schema,
        ids: ids.clone(),
        rows: HashMap::new(),
        blobs: vec![
            (
                content_blob_path(&content_sha).unwrap(),
                CONTENT_BYTES.to_vec(),
            ),
            (content_blob_path(&page_sha).unwrap(), PAGE_BYTES.to_vec()),
            (
                content_blob_path(&skill_script_sha).unwrap(),
                SKILL_SCRIPT_BYTES.to_vec(),
            ),
            (
                content_blob_path(&skill_ref_sha).unwrap(),
                SKILL_REF_BYTES.to_vec(),
            ),
            (
                content_blob_path(&skill_asset_sha).unwrap(),
                SKILL_ASSET_BYTES.to_vec(),
            ),
            (
                plugin_blob_path(&plugin_digest).unwrap(),
                plugin_archive.clone(),
            ),
        ],
        content_sha,
        page_sha,
        skill_script_sha,
        skill_ref_sha,
        skill_asset_sha,
        plugin_digest,
        plugin_archive,
    };

    let row = fixture.schema.row(
        "messages",
        json!({
            "message_id": ids.msg_owner.to_string(),
            "chat_id": ids.chat_owner.to_string(),
            "author": ids.owner.to_string(),
            "text": "Hello harbor from Ada",
            "text_folded": "hello harbor from ada",
            "at": 1_000_000_i64,
            "seq": 7,
            "runs_json": "[]",
            "mentions_json": "[]",
            "all_bots": 0,
            "compacted": 0,
        }),
    );
    fixture.rows.entry("messages").or_default().push(row);
    fixture.push_row(
        "threads",
        json!({
            "thread_id": ids.thread.to_string(),
            "group_id": ids.group.to_string(),
            "author": ids.owner.to_string(),
            "preview": "hello",
            "created": 1_000_000_i64,
            "created_seq": 7,
            "reply_count": 1,
            "participants_json": "[]",
            "last_activity": 2_000_000_i64,
            "last_activity_seq": 8,
            "last_run_status": "working",
            "plan_json": r#"[{"title":"Ship","state":"doing","note":"waiting"}]"#,
            "plan_updated_at": 1234_i64,
            "plan_updated_by": ids.bot_owner.to_string(),
        }),
    );
    fixture.push_row(
        "messages",
        json!({
            "message_id": ids.msg_member.to_string(),
            "chat_id": ids.chat_member.to_string(),
            "author": ids.member.to_string(),
            "text": "Bob historical note",
            "text_folded": "bob historical note",
            "at": 2_000_000_i64,
            "seq": 8,
            "runs_json": "[]",
            "mentions_json": "[]",
            "all_bots": 0,
            "compacted": 0,
        }),
    );
    fixture.push_row(
        "files",
        json!({
            "file_id": ids.file.to_string(),
            "chat_id": ids.chat_owner.to_string(),
            "name": "photo.txt",
            "name_folded": "photo.txt",
            "media_type": "text/plain",
            "sha256": fixture.content_sha.clone(),
            "size": CONTENT_BYTES.len() as i64,
            "author": ids.owner.to_string(),
            "at": 1_000_000_i64,
            "seq": 9,
        }),
    );
    fixture.push_row(
        "file_scopes",
        json!({
            "chat_id": ids.chat_owner.to_string(),
            "file_id": ids.file.to_string(),
            "name": "photo.txt",
            "name_folded": "photo.txt",
            "media_type": "text/plain",
            "sha256": fixture.content_sha.clone(),
            "size": CONTENT_BYTES.len() as i64,
            "author": ids.owner.to_string(),
            "at": 1_000_000_i64,
            "seq": 9,
        }),
    );
    fixture.push_row(
        "pages",
        json!({
            "page_id": ids.page.to_string(),
            "chat_id": ids.chat_owner.to_string(),
            "owner_id": ids.owner.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "title": "Report",
            "access": "{\"kind\":\"space\"}",
            "read_only": 0,
            "current_version": 1,
            "media_type": "text/html",
            "size": PAGE_BYTES.len() as i64,
            "sha256": fixture.page_sha.clone(),
            "created": 1_000_000_i64,
            "updated": 2_000_000_i64,
            "seq": 10,
        }),
    );
    fixture.push_row(
        "page_versions",
        json!({
            "page_id": ids.page.to_string(),
            "version": 1,
            "media_type": "text/html",
            "size": PAGE_BYTES.len() as i64,
            "sha256": fixture.page_sha.clone(),
            "at": 2_000_000_i64,
            "seq": 10,
        }),
    );
    fixture.push_row(
        "memories",
        json!({
            "memory_id": ids.memory.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "kind": "note",
            "scope": "owner",
            "author_id": ids.owner.to_string(),
            "author_bot": 0,
            "acting_id": ids.owner.to_string(),
            "source_id": ids.msg_owner.to_string(),
            "source_kind": "message",
            "text": "remember harbor",
            "at": 1_000_000_i64,
            "seq": 5,
        }),
    );
    fixture.push_row(
        "memory_tombstones",
        json!({
            "bot_id": ids.bot_owner.to_string(),
            "scope": "owner",
            "scope_id": "",
            "acting_user_id": ids.owner.to_string(),
            "match_hash": sha256_hex(b"remember harbor"),
            "text": "remember harbor",
            "removed_seq": 17_i64,
        }),
    );
    fixture.push_row(
        "vault_entries",
        json!({
            "entry_id": ids.vault_entry.to_string(),
            "owner_id": ids.owner.to_string(),
            "kind": "key",
            "name": "api-key",
            "label": "API Key",
            "hint": "keep it",
            "bots_json": "\"all\"",
            "sealed_id": "sealed-old-entry",
            "seq": 4,
            "ordinal": 0,
        }),
    );
    fixture.push_row(
        "vault_entries",
        json!({
            "entry_id": id(82).to_string(),
            "owner_id": ids.owner.to_string(),
            "kind": "secret",
            "name": "ephemeral",
            "label": "Ephemeral",
            "hint": "temp",
            "bots_json": "\"all\"",
            "ephemeral_run_id": ids.active_run.to_string(),
            "sealed_id": "sealed-ephemeral",
            "seq": 15,
            "ordinal": 1,
        }),
    );
    fixture.push_row(
        "skills",
        json!({
            "skill_id": ids.skill.to_string(),
            "library": "space",
            "name": "demo-skill",
            "description": "demo skill",
            "body": "body",
            "scripts_json": json!({
                "scripts": [{"name": "run.sh", "sha256": fixture.skill_script_sha.clone()}],
                "script_safety_history": {},
            }).to_string(),
            "references_json": json!([
                {"name": "ref.md", "sha256": fixture.skill_ref_sha.clone()}
            ]).to_string(),
            "assets_json": json!([
                {"name": "asset.png", "sha256": fixture.skill_asset_sha.clone()}
            ]).to_string(),
            "by_user_id": ids.owner.to_string(),
            "seq": 3,
            "ordinal": 0,
        }),
    );
    for (bot, owner, chat, name, workspace, computer, access) in [
        (
            ids.bot_owner,
            ids.owner,
            ids.chat_owner,
            "Scout",
            "Scout",
            ids.old_local,
            "{\"kind\":\"owner_only\"}",
        ),
        (
            ids.bot_member,
            ids.member,
            ids.chat_member,
            "Buddy",
            "Buddy",
            ids.old_ssh,
            "{\"kind\":\"everyone\"}",
        ),
    ] {
        fixture.push_row("bots", json!({
            "bot_id": bot.to_string(),
            "owner_id": owner.to_string(),
            "access_json": access,
            "manage_bots": 0,
            "name": name,
            "workspace_dir": workspace,
            "computer_id": computer.to_string(),
            "chat_id": chat.to_string(),
            "created": 1_000_000_i64,
            "full_access": 1,
            "grants_json": "[\"/source/secret\"]",
            "read_grants_json": "[\"/source/read\"]",
            "computer_access_json": format!("{{\"{computer}\":{{\"full_access\":true,\"grants\":[\"/source/secret\"],\"read_grants\":[]}}}}"),
            "skills_json": "[]",
            "mcps_json": "[]",
            "response_mode": "mentions",
            "starter_prompts_json": "[\"Plan the week\"]",
        }));
    }
    fixture.push_row(
        "computers",
        json!({
            "computer_id": ids.old_local.to_string(),
            "owner_id": ids.owner.to_string(),
            "kind": "local",
            "workspace": "/old/ada/workspace",
            "name": "Old Local",
            "sharing": "shared",
            "is_space": 0,
        }),
    );
    fixture.push_row(
        "computers",
        json!({
            "computer_id": ids.old_ssh.to_string(),
            "owner_id": ids.owner.to_string(),
            "kind": "ssh",
            "workspace": "/srv/old",
            "name": "Old SSH",
            "sharing": "exclusive",
            "is_space": 0,
            "ssh_json": "{}",
        }),
    );
    fixture.push_row(
        "computer_grants",
        json!({
            "computer_id": ids.old_local.to_string(),
            "bot_id": ids.bot_owner.to_string(),
        }),
    );
    fixture.push_row(
        "chats",
        json!({
            "chat_id": ids.chat_owner.to_string(),
            "owner_id": ids.owner.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "status": "working",
            "active_run_id": ids.active_run.to_string(),
            "plan_json": "[]",
            "work_plan_json": r#"[{"title":"Ship","state":"doing","note":"waiting"}]"#,
            "work_plan_updated_at": 1234_i64,
        }),
    );
    fixture.push_row(
        "chats",
        json!({
            "chat_id": ids.chat_member.to_string(),
            "owner_id": ids.member.to_string(),
            "bot_id": ids.bot_member.to_string(),
            "status": "idle",
            "work_plan_json": r#"[{"title":"Keep","state":"done","note":"ok"}]"#,
            "work_plan_updated_at": 5678_i64,
        }),
    );
    fixture.push_row(
        "runs",
        json!({
            "run_id": ids.active_run.to_string(),
            "chat_id": ids.chat_owner.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "acting_id": ids.owner.to_string(),
            "command_id": id(92).to_string(),
            "message_id": ids.msg_owner.to_string(),
            "origin": "chat",
            "quiet": 0,
            "status": "running",
            "started_at": 1_700_000_000_000_000_i64,
            "computer_id": ids.old_local.to_string(),
            "cwd": "/old/ada/workspace/project",
            "access_json": json!({
                "run": ids.active_run.to_string(),
                "full_access": true,
                "grants": ["/old/ada/workspace"],
                "read_grants": [],
                "cwd_writable": false,
                "computers": [{
                    "computer": ids.old_local.to_string(),
                    "full_access": true,
                    "grants": ["/old/ada/workspace"],
                    "read_grants": [],
                    "cwd_writable": false,
                }],
            }).to_string(),
            "seq": 15,
            "usage_seq": 15,
            "cwd_writable": 1,
            "steps_json": "[]",
            "plan_json": "[]",
        }),
    );
    fixture.push_row(
        "run_actions",
        json!({
            "action_id": ids.run_action.to_string(),
            "run_id": ids.active_run.to_string(),
            "step": 0,
            "seq": 15,
            "tool": "shell",
            "arguments_json": "{}",
            "computer_id": ids.old_local.to_string(),
            "script_sha256": fixture.skill_script_sha.clone(),
            "image_sha256": sha256_hex(b"old screenshot"),
            "finished": 0,
            "status": "running",
            "output": "partial",
            "truncated": 0,
            "omitted_bytes": 0,
            "screenshot_generation": 5,
        }),
    );
    fixture.push_row(
        "tasks",
        json!({
            "task_id": ids.task.to_string(),
            "group_id": ids.group.to_string(),
            "root_message_id": ids.msg_owner.to_string(),
            "thread_id": ids.thread.to_string(),
            "owner_id": ids.owner.to_string(),
            "state": "claimed",
            "active_run_id": ids.active_run.to_string(),
            "claimed_by_id": ids.owner.to_string(),
            "created": 1_000_000_i64,
            "changed_seq": 15,
            "tags_json": "[]",
            "needs_json": "[]",
        }),
    );
    fixture.push_row(
        "questions",
        json!({
            "question_id": ids.question.to_string(),
            "run_id": ids.active_run.to_string(),
            "chat_id": ids.chat_owner.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "acting_id": ids.owner.to_string(),
            "step": 0,
            "call": "question",
            "input_json": "{}",
            "expired": 0,
            "closed": 0,
            "seq": 15,
            "call_index": 0,
        }),
    );
    fixture.push_row(
        "groups",
        json!({
            "group_id": ids.group.to_string(),
            "owner_id": ids.owner.to_string(),
            "name": "Teachers",
            "created": 1_000_000_i64,
            "status": "working",
            "active_runs_json": serde_json::to_string(&[ids.active_run.to_string()]).unwrap(),
            "deleted_bots_json": "[]",
        }),
    );
    fixture.push_row(
        "boards",
        json!({
            "board_id": ids.board.to_string(),
            "owner_id": ids.owner.to_string(),
            "name": "Plan Board",
            "claimants_json": "[]",
            "tags_json": "[]",
            "created": 1_000_000_i64,
            "standalone": 0,
            "archived": 0,
            "deleted_bots_json": "[]",
        }),
    );
    fixture.push_row(
        "standing_works",
        json!({
            "work_id": ids.work.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "conversation_id": ids.chat_owner.to_string(),
            "creator_id": ids.owner.to_string(),
            "name": "Daily check",
            "trigger_json": "{\"kind\":\"schedule\",\"every_seconds\":3600}",
            "prompt": "Do the thing",
            "prompt_author_id": ids.owner.to_string(),
            "time_zone": "UTC",
            "paused": 0,
            "done": 0,
            "next_due": 4_000_000_000_000_000_i64,
            "seq": 6,
            "trigger_generation": 0,
        }),
    );
    fixture.push_row("space_settings", json!({
        "singleton": "singleton",
        "standing_work_paused": 0,
        "user_order_json": serde_json::to_string(&[ids.owner.to_string(), ids.member.to_string()]).unwrap(),
        "computer_order_json": serde_json::to_string(&[ids.old_local.to_string(), ids.old_ssh.to_string()]).unwrap(),
        "group_order_json": serde_json::to_string(&[ids.group.to_string()]).unwrap(),
        "limits_json": "{\"max_concurrent_runs_per_bot\":5,\"automations_concurrent\":4}",
        "updated_seq": 20,
    }));
    fixture.push_row(
        "space_users",
        json!({
            "user_id": ids.owner.to_string(),
            "display_name": "Ada",
            "role": "owner",
            "authenticator": 1,
            "updated_seq": 5,
        }),
    );
    fixture.push_row(
        "space_users",
        json!({
            "user_id": ids.member.to_string(),
            "display_name": "Bob",
            "role": "admin",
            "authenticator": 1,
            "updated_seq": 6,
        }),
    );
    let approval_card = json!({
        "approval": ids.approval.to_string(),
        "run": ids.active_run.to_string(),
        "bot": ids.bot_owner.to_string(),
        "computer": ids.old_local.to_string(),
        "transfer_from": ids.old_ssh.to_string(),
        "cwd": "/old/ada/workspace",
        "grant_folder": "/old/ada/workspace",
        "read_grant_folder": "/old/ada/workspace/read",
        "ssh_settings": "{\"host\":\"old.example\"}",
        "transfer_from_settings": "{\"path\":\"/old/ada/workspace\"}",
        "lasting_scope": {"kind": "folder", "path": "/old/ada/workspace"},
        "lasting_scope_display": {"kind": "folder", "path": "/old/ada/workspace"},
        "script_sha256": fixture.skill_script_sha.clone(),
    })
    .to_string();
    fixture.push_row(
        "approvals",
        json!({
            "approval_id": ids.approval.to_string(),
            "run_id": ids.active_run.to_string(),
            "chat_id": ids.chat_owner.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "action_id": ids.run_action.to_string(),
            "tool": "shell",
            "summary": "Run shell",
            "reason": "rule",
            "decided": null,
            "expired": 0,
            "seq": 15,
            "handoff": 0,
            "card_json": approval_card,
        }),
    );
    fixture.push_row(
        "approval_rules",
        json!({
            "rule_id": ids.rule_computer.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "user_id": ids.owner.to_string(),
            "effect": "allow",
            "tool": "shell",
            "command_prefix": null,
            "path_prefix": "/old/ada/workspace",
            "screen": 0,
            "app_computer_id": null,
            "computer_id": ids.old_local.to_string(),
            "seq": 12,
            "ordinal": 0,
        }),
    );
    fixture.push_row(
        "approval_rules",
        json!({
            "rule_id": id(87).to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "user_id": ids.owner.to_string(),
            "effect": "allow",
            "tool": "app_act",
            "screen": 0,
            "app_computer_id": ids.old_ssh.to_string(),
            "computer_id": null,
            "seq": 12,
            "ordinal": 1,
        }),
    );
    fixture.push_row(
        "approval_rules",
        json!({
            "rule_id": ids.rule_home.to_string(),
            "bot_id": ids.bot_owner.to_string(),
            "user_id": ids.owner.to_string(),
            "effect": "ask",
            "tool": "read_file",
            "command_prefix": "cat",
            "screen": 0,
            "app_computer_id": null,
            "computer_id": null,
            "seq": 13,
            "ordinal": 2,
        }),
    );
    fixture.push_row(
        "plugins",
        json!({
            "plugin_id": ids.plugin_row.to_string(),
            "name": "demo",
            "version": "1.0.0",
            "digest": fixture.plugin_digest.clone(),
            "source": "builtin",
            "enabled": 1,
            "servers_json": "[]",
            "skills_json": "[]",
            "skipped_json": "[]",
            "seq": 3,
            "ordinal": 0,
        }),
    );
    fixture.push_row(
        "user_preferences",
        json!({
            "user_id": ids.owner.to_string(),
            "primary_bot_initialized": 0,
        }),
    );
    fixture.push_row(
        "library_pins",
        json!({
            "user_id": ids.owner.to_string(),
            "scope_id": ids.bot_owner.to_string(),
            "item_kind": "page",
            "item_id": id(91).to_string(),
            "pinned_at": 1_700_000_000_000_000_i64,
        }),
    );
    fixture.push_row(
        "approval_exceptions",
        json!({
            "user_id": ids.owner.to_string(),
            "id": "01890000-0000-7000-8000-0000000000e1",
            "effect": "ask",
            "text": "Confirm transfers",
            "enabled": 1,
            "created_at": 1_700_000_000_000_001_i64,
        }),
    );
    fixture.push_row(
        "labs_overrides",
        json!({
            "scope": "space",
            "user_id": "",
            "flag_key": "retired_space_lab",
            "enabled": 1,
            "updated_seq": 7_i64,
        }),
    );
    fixture.push_row(
        "labs_overrides",
        json!({
            "scope": "user",
            "user_id": ids.owner.to_string(),
            "flag_key": "retired_user_lab",
            "enabled": 0,
            "updated_seq": 8_i64,
        }),
    );
    fixture.push_row(
        "user_locales",
        json!({
            "user_id": ids.owner.to_string(),
            "locale": "zh-CN",
            "updated_at": 1_700_000_000_000_002_i64,
        }),
    );
    fixture.push_row(
        "digest_watermarks",
        json!({
            "user_id": ids.owner.to_string(),
            "seen_seq": 12_i64,
            "seen_at": 1_700_000_000_000_003_i64,
        }),
    );
    fixture.push_row(
        "accounts",
        json!({
            "id": ids.owner.to_string(),
            "display_name": "Ada",
            "password_hash": "legacy-owner-hash",
            "is_admin": 1,
            "created_at": 100,
            "role": "owner",
        }),
    );
    fixture.push_row(
        "accounts",
        json!({
            "id": ids.member.to_string(),
            "display_name": "Bob",
            "password_hash": "legacy-member-hash",
            "is_admin": 1,
            "created_at": 200,
            "role": "admin",
        }),
    );
    fixture.push_row(
        "account_identities",
        json!({
            "account_id": ids.owner.to_string(),
            "issuer": "neha-host",
            "subject": "source-owner-subject",
            "created_at": 100,
        }),
    );
    fixture
}

fn render_tables(fixture: &Fixture) -> BTreeMap<&'static str, Vec<u8>> {
    let mut tables = BTreeMap::new();
    for table in EXPORT_TABLES {
        let mut bytes = Vec::new();
        if let Some(rows) = fixture.rows.get(table) {
            for row in rows {
                bytes.extend_from_slice(serde_json::to_string(row).unwrap().as_bytes());
                bytes.push(b'\n');
            }
        }
        tables.insert(*table, bytes);
    }
    tables
}

fn render_manifest(
    fixture: &Fixture,
    tables: &BTreeMap<&'static str, Vec<u8>>,
    blobs: &[(String, Vec<u8>)],
) -> ExportManifest {
    let table_rows = |table: &str| fixture.rows.get(table).map_or(0, |rows| rows.len() as u64);
    ExportManifest {
        format: EXPORT_FORMAT.to_owned(),
        created_at: 1_700_000_000_000_000,
        source: ExportSource {
            space_id: fixture.ids.source_space,
            name: "Source Space".to_owned(),
            address: "source".to_owned(),
            schema_version: neha_record_sql::schema::SCHEMA_VERSION,
            host_schema_version: 17,
        },
        meta: ExportMeta {
            schema_version: neha_record_sql::schema::SCHEMA_VERSION,
            min_reader_version: neha_record_sql::schema::SCHEMA_VERSION,
            last_seq: 20,
            floor_seq: 5,
            projection_seq: 20,
            hot_state_manifest_version: "32".to_owned(),
            max_authority_kind_version: "36".to_owned(),
            used_bot_workspace_dirs: vec!["old-bot-folder".to_owned()],
        },
        tables: EXPORT_TABLES
            .iter()
            .map(|table| {
                let bytes = tables.get(table).unwrap();
                ExportTable {
                    name: (*table).to_owned(),
                    rows: table_rows(table),
                    bytes: bytes.len() as u64,
                    sha256: sha256_hex(bytes),
                }
            })
            .collect(),
        blobs: blobs
            .iter()
            .map(|(relative, bytes)| {
                let plugin = relative.starts_with("plugins/");
                ExportBlob {
                    path: relative.clone(),
                    sha256: sha256_hex(bytes),
                    size: bytes.len() as u64,
                    kind: if plugin {
                        BlobKind::Plugin
                    } else {
                        BlobKind::Content
                    },
                    digest: plugin.then(|| {
                        relative
                            .strip_prefix("plugins/")
                            .unwrap()
                            .strip_suffix(".tar.gz")
                            .unwrap()
                            .to_owned()
                    }),
                }
            })
            .collect(),
        stripped: vec![],
    }
}

async fn write_archive(
    tables: &BTreeMap<&'static str, Vec<u8>>,
    table_order: &[&'static str],
    blobs: &[(String, Vec<u8>)],
    manifest: &ExportManifest,
) -> Vec<u8> {
    let mut writer = ArchiveWriter::new(Vec::new()).await.unwrap();
    for table in table_order {
        writer
            .append_entry_bytes(&table_archive_path(table), tables.get(table).unwrap())
            .await
            .unwrap();
    }
    for (relative, bytes) in blobs {
        writer
            .append_entry_bytes(&blob_archive_path(relative), bytes)
            .await
            .unwrap();
    }
    writer.append_manifest(manifest).await.unwrap();
    writer.finish().await.unwrap()
}

/// Writes an archive with raw manifest JSON so tests can exercise importer
/// validation of manifests the writer itself would refuse to emit.
async fn write_archive_with_raw_manifest(
    tables: &BTreeMap<&'static str, Vec<u8>>,
    blobs: &[(String, Vec<u8>)],
    manifest_json: &[u8],
) -> Vec<u8> {
    let mut writer = ArchiveWriter::new(Vec::new()).await.unwrap();
    for table in EXPORT_TABLES {
        writer
            .append_entry_bytes(&table_archive_path(table), tables.get(table).unwrap())
            .await
            .unwrap();
    }
    for (relative, bytes) in blobs {
        writer
            .append_entry_bytes(&blob_archive_path(relative), bytes)
            .await
            .unwrap();
    }
    writer
        .append_entry_bytes("manifest.json", manifest_json)
        .await
        .unwrap();
    writer.finish().await.unwrap()
}

async fn build_archive(fixture: &Fixture) -> Vec<u8> {
    let tables = render_tables(fixture);
    let manifest = render_manifest(fixture, &tables, &fixture.blobs);
    Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &fixture.blobs,
        &manifest,
    ))
    .await
}

fn raw_tar_gz(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut builder = tar::Builder::new(&mut gz);
        for (path, kind, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_size(data.len() as u64);
            if *kind == b'2' {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_link_name("target").unwrap();
            } else {
                header.set_entry_type(tar::EntryType::Regular);
            }
            let name = path.as_bytes();
            assert!(name.len() <= 100);
            header.as_mut_bytes()[..100].fill(0);
            header.as_mut_bytes()[..name.len()].copy_from_slice(name);
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.finish().unwrap();
    }
    gz.finish().unwrap()
}

fn target_path(root: &TempDir, name: &str) -> std::path::PathBuf {
    root.path().join("spaces").join(name)
}

async fn assert_rejected(root: &TempDir, name: &str, archive: &[u8]) {
    let target = target_path(root, name);
    let error = Box::pin(import_sqlite_archive(
        &target,
        archive,
        Id::new(),
        "host:owner-subject",
        "Owner",
    ))
    .await
    .expect_err(name);
    assert!(
        matches!(
            error,
            TransferError::InvalidArchive(_)
                | TransferError::InvalidDestination(_)
                | TransferError::CorruptBlob { .. }
        ),
        "{name}: unexpected error kind {error:?}"
    );
    assert!(
        !target.exists(),
        "{name}: rejected import must not leave the Space home"
    );
    let spaces = root.path().join("spaces");
    if spaces.is_dir() {
        let leftovers = std::fs::read_dir(&spaces)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name())
            .collect::<Vec<_>>();
        assert!(
            leftovers.is_empty(),
            "{name}: rejected import left temporary entries {leftovers:?}"
        );
    }
}

async fn assert_no_old_machine_refs(conn: &mut SqliteConnection, needles: &[&str]) {
    for table in EXPORT_TABLES {
        let columns = sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA table_info(\"{table}\")"
        )))
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        for column in columns {
            let name: String = column.try_get("name").unwrap();
            for needle in needles {
                let query = format!(
                    "SELECT COUNT(*) FROM \"{table}\" WHERE instr(CAST(\"{name}\" AS TEXT), ?) > 0"
                );
                let hits: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
                    .bind(needle)
                    .fetch_one(&mut *conn)
                    .await
                    .unwrap();
                assert_eq!(
                    hits, 0,
                    "{table}.{name} still contains source machine reference {needle:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn import_sqlite_archive_round_trip_sanitizes_and_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Box::pin(fixture()).await;
    let archive = Box::pin(build_archive(&fixture)).await;
    let space_id = Id::new();
    let target = target_path(&dir, &space_id.to_string());
    let owner_subject = "neha-host:imported-owner-subject";
    let summary = Box::pin(import_sqlite_archive(
        &target,
        archive.as_slice(),
        space_id,
        owner_subject,
        "Owner",
    ))
    .await
    .unwrap();

    assert_eq!(summary.tables, EXPORT_TABLES.len());
    assert_eq!(summary.rows, fixture.row_count());
    assert_eq!(summary.blobs, fixture.blobs.len());
    assert_eq!(summary.owner_account_id, fixture.ids.owner);
    assert_eq!(summary.source_space_id, fixture.ids.source_space);

    let db_path = target.join("db").join("neha.sqlite3");
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
        .await
        .unwrap();
    let meta: HashMap<String, String> = sqlx::query("SELECT key, value FROM meta ORDER BY key")
        .fetch_all(&mut conn)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.get::<String, _>("key"), row.get::<String, _>("value")))
        .collect();
    assert_eq!(meta.get("last_seq").map(String::as_str), Some("20"));
    assert_eq!(meta.get("floor_seq").map(String::as_str), Some("20"));
    for key in [
        "projection_seq",
        "hot_state_manifest_version",
        "max_authority_kind_version",
    ] {
        assert!(
            !meta.contains_key(key),
            "a schema-78 import must not write retired marker {key}"
        );
    }
    assert_eq!(
        meta.get("min_reader_version").map(String::as_str),
        Some(neha_record_sql::schema::SCHEMA_VERSION.to_string().as_str())
    );
    assert_eq!(
        meta.get("space_scope").map(String::as_str),
        Some(space_id.to_string().as_str())
    );
    assert!(!meta.contains_key("used_bot_workspace_dirs"));
    let computer_id: String = sqlx::query_scalar("SELECT computer_id FROM computers")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let reservations: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT computer_id, folder_name, owner_bot_id \
         FROM bot_workspace_dir_reservations ORDER BY folder_name",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        reservations,
        vec![
            (
                computer_id.clone(),
                "buddy".to_owned(),
                Some(fixture.ids.bot_member.to_string()),
            ),
            (computer_id.clone(), "old-bot-folder".to_owned(), None,),
            (
                computer_id.clone(),
                "scout".to_owned(),
                Some(fixture.ids.bot_owner.to_string()),
            ),
        ],
        "import writes live Bot owners and historical tombstones into the schema 70 table"
    );
    assert!(!meta.contains_key("rebuild_cursor"));

    let accounts: Vec<(String, String, String, i64, String)> = sqlx::query_as(
        "SELECT id, display_name, password_hash, is_admin, role FROM accounts ORDER BY id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let owner_row = accounts
        .iter()
        .find(|row| row.0 == fixture.ids.owner.to_string())
        .unwrap();
    assert_eq!(owner_row.1, "Owner");
    assert_eq!(owner_row.2, "!");
    assert_eq!(owner_row.3, 1);
    assert_eq!(owner_row.4, "owner");
    let member_row = accounts
        .iter()
        .find(|row| row.0 == fixture.ids.member.to_string())
        .unwrap();
    assert_eq!(member_row.1, "Bob");
    assert_eq!(member_row.2, "!");
    assert_eq!(member_row.3, 0);
    assert_eq!(member_row.4, "member");

    let users: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT user_id, display_name, role, authenticator FROM space_users ORDER BY user_id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let owner_user = users
        .iter()
        .find(|row| row.0 == fixture.ids.owner.to_string())
        .unwrap();
    assert_eq!(owner_user.1, "Owner");
    assert_eq!(owner_user.2, "owner");
    assert_eq!(owner_user.3, 0);
    let member_user = users
        .iter()
        .find(|row| row.0 == fixture.ids.member.to_string())
        .unwrap();
    assert_eq!(member_user.1, "Bob");
    assert_eq!(member_user.2, "member");
    assert_eq!(member_user.3, 0);

    let pins: Vec<(String, String, String, String, i64)> =
        sqlx::query_as("SELECT user_id, scope_id, item_kind, item_id, pinned_at FROM library_pins")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        pins,
        vec![(
            fixture.ids.owner.to_string(),
            fixture.ids.bot_owner.to_string(),
            "page".to_owned(),
            id(91).to_string(),
            1_700_000_000_000_000_i64,
        )]
    );
    let exceptions: Vec<(String, String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT user_id, id, effect, text, enabled, created_at FROM approval_exceptions",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        exceptions,
        vec![(
            fixture.ids.owner.to_string(),
            "01890000-0000-7000-8000-0000000000e1".to_owned(),
            "ask".to_owned(),
            "Confirm transfers".to_owned(),
            1,
            1_700_000_000_000_001_i64,
        )]
    );
    let labs: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT scope, user_id, flag_key, enabled, updated_seq FROM labs_overrides \
         ORDER BY scope ASC, user_id ASC, flag_key ASC",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        labs,
        vec![
            (
                "space".to_owned(),
                String::new(),
                "retired_space_lab".to_owned(),
                1,
                7,
            ),
            (
                "user".to_owned(),
                fixture.ids.owner.to_string(),
                "retired_user_lab".to_owned(),
                0,
                8,
            ),
        ]
    );
    let locales: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT user_id, locale, updated_at FROM user_locales")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        locales,
        vec![(
            fixture.ids.owner.to_string(),
            "zh-CN".to_owned(),
            1_700_000_000_000_002_i64,
        )]
    );
    let watermarks: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT user_id, seen_seq, seen_at FROM digest_watermarks \
         ORDER BY user_id ASC",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        watermarks,
        vec![(
            fixture.ids.owner.to_string(),
            12_i64,
            1_700_000_000_000_003_i64,
        )]
    );
    let tombstones: Vec<(String, String, String, String, String, String, i64)> = sqlx::query_as(
        "SELECT bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq \
         FROM memory_tombstones",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        tombstones,
        vec![(
            fixture.ids.bot_owner.to_string(),
            "owner".to_owned(),
            String::new(),
            fixture.ids.owner.to_string(),
            sha256_hex(b"remember harbor"),
            "remember harbor".to_owned(),
            17_i64,
        )],
        "memory tombstones travel with the archive while events stay stripped"
    );
    for stripped in ["channel_delivered_cards", "channel_missed_notices"] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {stripped}"
        )))
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(count, 0, "{stripped} must stay stripped across transfer");
    }
    // The archive strips both schema 69 totals tables and the immutable
    // ledger: the imported Space rebuilds usage totals from its copied `runs`
    // rows (including a started Run with zero tokens, which still establishes
    // `since_started_at`) and leaves cost totals empty because `usage_records`
    // never travels.
    let cost_totals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_cost_totals")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(
        cost_totals, 0,
        "stripped usage_records leave no cost totals"
    );
    let totals: Vec<(String, i64)> =
        sqlx::query_as("SELECT bot_id, since_started_at FROM bot_usage_totals ORDER BY bot_id")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        totals,
        vec![(fixture.ids.bot_owner.to_string(), 1_700_000_000_000_000_i64)],
        "an imported started Run rebuilds its Bot's usage totals"
    );
    let zero_counters: i64 = sqlx::query_scalar(
        "SELECT uncached_input_hi + uncached_input_lo + cache_read_hi + cache_read_lo \
                + cache_write_hi + cache_write_lo + output_hi + output_lo \
                + reasoning_hi + reasoning_lo + web_search_requests_hi + web_search_requests_lo \
         FROM bot_usage_totals",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(zero_counters, 0);

    let identities: Vec<(String, String, String)> =
        sqlx::query_as("SELECT account_id, issuer, subject FROM account_identities")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(identities.len(), 1);
    assert_eq!(identities[0].0, fixture.ids.owner.to_string());
    assert_eq!(identities[0].1, "neha-host");
    assert_eq!(identities[0].2, owner_subject);

    let sealed: Option<String> = sqlx::query_scalar("SELECT sealed_id FROM vault_entries")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(sealed, None);
    let paused: i64 = sqlx::query_scalar("SELECT paused FROM standing_works")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(paused, 1);
    let run_status: String = sqlx::query_scalar("SELECT status FROM runs")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(run_status, "cancelled");
    let chat: ChatWorkPlanRow = sqlx::query_as(
        "SELECT status, active_run_id, plan_json, waiting_json, work_plan_json, \
         work_plan_updated_at FROM chats WHERE chat_id = ?",
    )
    .bind(fixture.ids.chat_owner.to_string())
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(chat.0, "idle");
    assert_eq!(chat.1, None);
    assert_eq!(chat.2, None);
    assert_eq!(chat.3, None);
    assert_eq!(chat.4, None);
    assert_eq!(chat.5, None);
    let idle_chat: (String, Option<String>, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT status, active_run_id, work_plan_json, work_plan_updated_at \
         FROM chats WHERE chat_id = ?",
    )
    .bind(fixture.ids.chat_member.to_string())
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(idle_chat.0, "idle");
    assert_eq!(idle_chat.1, None);
    assert_eq!(
        idle_chat.2.as_deref(),
        Some(r#"[{"title":"Keep","state":"done","note":"ok"}]"#)
    );
    assert_eq!(idle_chat.3, Some(5678));
    let question: (i64, i64) = sqlx::query_as("SELECT expired, closed FROM questions")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(question, (0, 1));
    let group: (String, String) = sqlx::query_as("SELECT status, active_runs_json FROM groups")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(group.0, "idle");
    assert_eq!(group.1, "[]");
    let action: RunActionRow = sqlx::query_as(
        "SELECT finished, status, output, truncated, omitted_bytes, error, shell_json, \
             image_sha256, screenshot_generation FROM run_actions",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(action.0, 1);
    assert_eq!(action.1, "unknown");
    assert_eq!(action.2, "");
    assert_eq!(action.3, 0);
    assert_eq!(action.4, 0);
    assert_eq!(action.5, None);
    assert_eq!(action.6, None);
    assert_eq!(action.7, None);
    assert_eq!(action.8, None);
    let task: (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT state, active_run_id, claimed_by_id FROM tasks")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(task, ("ready".to_owned(), None, None));
    let thread: (String, Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT last_run_status, plan_json, plan_updated_at, plan_updated_by FROM threads",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(thread, ("idle".to_owned(), None, None, None));
    let vault_rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT entry_id, sealed_id FROM vault_entries ORDER BY entry_id")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(vault_rows.len(), 1);
    assert_eq!(vault_rows[0].0, fixture.ids.vault_entry.to_string());
    assert_eq!(vault_rows[0].1, None);
    for table in [
        "space_secrets",
        "vault_values",
        "space_master_keys",
        "computer_grants",
        "events",
    ] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&mut conn)
                .await
                .unwrap();
        assert_eq!(count, 0, "{table} must stay empty");
    }

    let computers: Vec<ComputerRow> = sqlx::query_as(
        "SELECT computer_id, owner_id, kind, workspace, name, sharing, is_space FROM computers",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(computers.len(), 1);
    let computer = &computers[0];
    let new_computer_id: Id = computer.0.parse().unwrap();
    assert_eq!(computer.1, fixture.ids.owner.to_string());
    assert_eq!(computer.2, "local");
    assert_eq!(computer.3.as_deref(), Some(""));
    assert_eq!(computer.4, "This computer");
    assert_eq!(computer.5, "shared");
    assert_eq!(computer.6, 1);
    assert_ne!(new_computer_id, fixture.ids.old_local);
    assert_ne!(new_computer_id, fixture.ids.old_ssh);
    let bot_computers: Vec<String> =
        sqlx::query_scalar("SELECT computer_id FROM bots ORDER BY bot_id")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(bot_computers.len(), 2);
    assert!(
        bot_computers
            .iter()
            .all(|computer| computer == &new_computer_id.to_string())
    );
    let bot_access: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT full_access, grants_json, read_grants_json, computer_access_json FROM bots",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(bot_access.len(), 2);
    for (full_access, grants, read_grants, computer_access) in &bot_access {
        assert_eq!(*full_access, 0);
        assert_eq!(grants, "[]");
        assert_eq!(read_grants, "[]");
        assert_eq!(computer_access, "{}");
    }
    let starter_prompts: Vec<Option<String>> =
        sqlx::query_scalar("SELECT starter_prompts_json FROM bots ORDER BY bot_id")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(starter_prompts.len(), 2);
    assert!(
        starter_prompts
            .iter()
            .all(|prompts| prompts.as_deref() == Some("[\"Plan the week\"]")),
        "starter prompts travel with each Bot row: {starter_prompts:?}"
    );

    let order: String = sqlx::query_scalar("SELECT computer_order_json FROM space_settings")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let order_ids: Vec<Id> = serde_json::from_str(&order).unwrap();
    assert_eq!(order_ids, vec![new_computer_id]);
    let limits: Option<String> = sqlx::query_scalar("SELECT limits_json FROM space_settings")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(
        limits.as_deref(),
        Some("{\"max_concurrent_runs_per_bot\":5,\"automations_concurrent\":4}"),
        "Space concurrency overrides travel with space_settings"
    );

    let new_id_text = new_computer_id.to_string();
    let run: RunReferenceRow =
        sqlx::query_as("SELECT computer_id, cwd, access_json, status FROM runs")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(run.0.as_deref(), Some(new_id_text.as_str()));
    assert_eq!(run.1, None);
    assert_eq!(run.2, None);
    assert_eq!(run.3, "cancelled");
    let cwd_writable: i64 = sqlx::query_scalar("SELECT cwd_writable FROM runs")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(cwd_writable, 0);
    let action_refs: ActionReferenceRow =
        sqlx::query_as("SELECT computer_id, script_sha256, image_sha256 FROM run_actions")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(action_refs.0.as_deref(), Some(new_id_text.as_str()));
    assert_eq!(
        action_refs.1.as_deref(),
        Some(fixture.skill_script_sha.as_str())
    );
    assert_eq!(action_refs.2, None);
    let (card_json, approval_expired): (String, i64) =
        sqlx::query_as("SELECT card_json, expired FROM approvals")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(approval_expired, 1);
    let card: Value = serde_json::from_str(&card_json).unwrap();
    assert_eq!(card["computer"], json!(new_id_text));
    for key in [
        "transfer_from",
        "cwd",
        "grant_folder",
        "read_grant_folder",
        "ssh_settings",
        "transfer_from_settings",
        "lasting_scope",
        "lasting_scope_display",
    ] {
        assert!(
            card.get(key).is_some_and(Value::is_null),
            "approval card {key} must be cleared"
        );
    }
    assert_eq!(card["script_sha256"], json!(fixture.skill_script_sha));
    assert!(!card_json.contains("/old/"));
    let rules: Vec<RuleRow> = sqlx::query_as(
        "SELECT rule_id, computer_id, app_computer_id, path_prefix FROM approval_rules ORDER BY rule_id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].0, fixture.ids.rule_home.to_string());
    assert_eq!(rules[0].1, None);
    assert_eq!(rules[0].2, None);
    assert_eq!(rules[0].3, None);
    let skills: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM skills")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(skills, 1);
    let old_local = fixture.ids.old_local.to_string();
    let old_ssh = fixture.ids.old_ssh.to_string();
    assert_no_old_machine_refs(
        &mut conn,
        &[
            old_local.as_str(),
            old_ssh.as_str(),
            "/old/ada/workspace",
            "/srv/old",
        ],
    )
    .await;

    let authors: Vec<(String, String)> =
        sqlx::query_as("SELECT message_id, author FROM messages ORDER BY message_id")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(authors.len(), 2);
    assert!(authors.contains(&(
        fixture.ids.msg_owner.to_string(),
        fixture.ids.owner.to_string()
    )));
    assert!(authors.contains(&(
        fixture.ids.msg_member.to_string(),
        fixture.ids.member.to_string()
    )));
    let mut fts: Vec<String> =
        sqlx::query_scalar("SELECT message_id FROM messages_fts WHERE messages_fts MATCH 'harbor'")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    fts.sort();
    assert_eq!(fts, vec![fixture.ids.msg_owner.to_string()]);
    let historical: Vec<String> = sqlx::query_scalar(
        "SELECT message_id FROM messages_fts WHERE messages_fts MATCH 'historical'",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(historical, vec![fixture.ids.msg_member.to_string()]);

    let file_sha: String = sqlx::query_scalar("SELECT sha256 FROM files")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(file_sha, fixture.content_sha);
    let page_sha: String = sqlx::query_scalar("SELECT sha256 FROM pages")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(page_sha, fixture.page_sha);
    let versions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM page_versions")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(versions, 1);
    let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(memories, 1);
    let plugin_digest: String = sqlx::query_scalar("SELECT digest FROM plugins")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(plugin_digest, fixture.plugin_digest);
    conn.close().await.unwrap();

    let record = Arc::new(Store::open(&db_path).await.unwrap());
    let projected = record.open_projected().await.unwrap();
    assert_eq!(projected.seq(), Seq::from_i64(20).unwrap());
    assert_eq!(projected.shared_state().read().unwrap().users.len(), 2);
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the projection released its imported record")
        .close()
        .await
        .unwrap();

    let blobs_dir = target.join("blobs");
    for (relative, expected) in [
        (
            content_blob_path(&fixture.content_sha).unwrap(),
            CONTENT_BYTES,
        ),
        (content_blob_path(&fixture.page_sha).unwrap(), PAGE_BYTES),
        (
            content_blob_path(&fixture.skill_script_sha).unwrap(),
            SKILL_SCRIPT_BYTES,
        ),
        (
            content_blob_path(&fixture.skill_ref_sha).unwrap(),
            SKILL_REF_BYTES,
        ),
        (
            content_blob_path(&fixture.skill_asset_sha).unwrap(),
            SKILL_ASSET_BYTES,
        ),
        (
            plugin_blob_path(&fixture.plugin_digest).unwrap(),
            fixture.plugin_archive.as_slice(),
        ),
    ] {
        let path = relative
            .split('/')
            .fold(blobs_dir.clone(), |path, component| path.join(component));
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }
    assert!(!target.join("secrets").join("master.key").exists());
    assert!(!target.join("state").join("postgres-space-id").exists());

    let home = neha_space::Home::resolve(target.as_path()).unwrap();
    let record = Arc::new(
        Store::open_with_space(home, Some(&space_id.to_string()))
            .await
            .unwrap(),
    );
    let projected = record.open_projected().await.unwrap();
    {
        let shared = projected.shared_state();
        let state = shared.read().unwrap();
        assert_eq!(state.users.len(), 2);
        assert_eq!(state.users[&fixture.ids.owner].role, Role::Owner);
        assert_eq!(state.users[&fixture.ids.owner].display_name, "Owner");
        assert_eq!(state.users[&fixture.ids.member].role, Role::Member);
        assert_eq!(state.users[&fixture.ids.member].display_name, "Bob");
        assert!(!state.users[&fixture.ids.member].authenticator);
        assert_eq!(state.computers.len(), 1);
        let computer = state.computers.values().next().unwrap();
        assert_eq!(computer.id, new_computer_id);
        assert_eq!(computer.owner, fixture.ids.owner);
        assert_eq!(computer.kind, "local");
        assert!(computer.space);
        assert_eq!(computer.name, "This computer");
        assert_eq!(computer.working_dir, "");
        assert_eq!(state.computer_order, vec![new_computer_id]);
        assert!(
            state
                .bots
                .values()
                .all(|bot| bot.computer == new_computer_id)
        );
        assert_eq!(state.automation.len(), 1);
        assert!(state.automation[&fixture.ids.work].paused);
        assert!(!state.automation[&fixture.ids.work].done);
        assert_eq!(state.plugins.len(), 1);
        assert_eq!(state.plugins[0].digest, fixture.plugin_digest);
    }
    drop(projected);
    let record = Arc::try_unwrap(record).ok().expect("single record handle");
    record.close().await.unwrap();

    cleanup_sqlite_space_dir(&target);
    assert!(!target.exists());
    cleanup_sqlite_space_dir(&target);
    assert!(!target.exists());
}

#[tokio::test]
async fn import_sqlite_archive_renames_colliding_historical_member() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = Box::pin(fixture()).await;
    for row in fixture.rows.get_mut("accounts").unwrap() {
        if row["id"] == json!(fixture.ids.member.to_string()) {
            row["display_name"] = json!("Owner");
        }
    }
    for row in fixture.rows.get_mut("space_users").unwrap() {
        if row["user_id"] == json!(fixture.ids.member.to_string()) {
            row["display_name"] = json!("Owner");
        }
    }
    let archive = Box::pin(build_archive(&fixture)).await;
    let space_id = Id::new();
    let target = target_path(&dir, &space_id.to_string());
    let summary = Box::pin(import_sqlite_archive(
        &target,
        archive.as_slice(),
        space_id,
        "neha-host:collision-owner",
        "Owner",
    ))
    .await
    .unwrap();
    assert_eq!(summary.owner_account_id, fixture.ids.owner);

    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(target.join("db").join("neha.sqlite3")),
    )
    .await
    .unwrap();
    let account_names: HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("SELECT id, display_name FROM accounts")
            .fetch_all(&mut conn)
            .await
            .unwrap()
            .into_iter()
            .collect();
    assert_eq!(
        account_names
            .get(&fixture.ids.owner.to_string())
            .map(String::as_str),
        Some("Owner")
    );
    assert_eq!(
        account_names
            .get(&fixture.ids.member.to_string())
            .map(String::as_str),
        Some("Owner (archived)")
    );
    let user_names: HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("SELECT user_id, display_name FROM space_users")
            .fetch_all(&mut conn)
            .await
            .unwrap()
            .into_iter()
            .collect();
    assert_eq!(
        user_names
            .get(&fixture.ids.owner.to_string())
            .map(String::as_str),
        Some("Owner")
    );
    assert_eq!(
        user_names
            .get(&fixture.ids.member.to_string())
            .map(String::as_str),
        Some("Owner (archived)")
    );
    conn.close().await.unwrap();
    cleanup_sqlite_space_dir(&target);
}

#[tokio::test]
async fn import_sqlite_archive_rejects_tampered_manifests() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Box::pin(fixture()).await;
    let tables = render_tables(&fixture);
    let manifest = render_manifest(&fixture, &tables, &fixture.blobs);

    // A table entry whose bytes differ from the manifest's checksum.
    let mut changed = tables.clone();
    let messages = changed.get_mut("messages").unwrap();
    let position = messages
        .windows(b"Hello harbor".len())
        .position(|window| window == b"Hello harbor")
        .unwrap();
    messages[position..position + "Hello harbor".len()].copy_from_slice(b"Hello harb0r");
    let archive = Box::pin(write_archive(
        &changed,
        EXPORT_TABLES,
        &fixture.blobs,
        &manifest,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "hash-mismatch", &archive)).await;

    // Wrong row count in the manifest.
    let mut wrong_rows = manifest.clone();
    wrong_rows
        .tables
        .iter_mut()
        .find(|table| table.name == "messages")
        .unwrap()
        .rows += 1;
    let archive = Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &fixture.blobs,
        &wrong_rows,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "wrong-rows", &archive)).await;

    // Missing table entry and missing blob entry.
    let without_memories: Vec<&str> = EXPORT_TABLES
        .iter()
        .copied()
        .filter(|table| *table != "memories")
        .collect();
    let archive = Box::pin(write_archive(
        &tables,
        &without_memories,
        &fixture.blobs,
        &manifest,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "missing-table", &archive)).await;
    let archive = Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &fixture.blobs[..fixture.blobs.len() - 1],
        &manifest,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "missing-blob", &archive)).await;

    // Extra blob entry not listed by the manifest.
    let extra_bytes = b"unlisted blob";
    let extra_sha = sha256_hex(extra_bytes);
    let mut extra_blobs = fixture.blobs.clone();
    extra_blobs.push((content_blob_path(&extra_sha).unwrap(), extra_bytes.to_vec()));
    let archive = Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &extra_blobs,
        &manifest,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "extra-blob", &archive)).await;

    // Tables out of canonical export order are refused even when valid.
    let mut reordered: Vec<&str> = EXPORT_TABLES.to_vec();
    let runs_index = reordered.iter().position(|table| *table == "runs").unwrap();
    reordered.swap(runs_index, runs_index + 1);
    let archive = Box::pin(write_archive(
        &tables,
        &reordered,
        &fixture.blobs,
        &manifest,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "reordered-tables", &archive)).await;

    // A blob entry before the table entries is refused.
    let mut writer = ArchiveWriter::new(Vec::new()).await.unwrap();
    let (first_blob, first_bytes) = &fixture.blobs[0];
    writer
        .append_entry_bytes(&blob_archive_path(first_blob), first_bytes)
        .await
        .unwrap();
    for table in EXPORT_TABLES {
        writer
            .append_entry_bytes(&table_archive_path(table), tables.get(table).unwrap())
            .await
            .unwrap();
    }
    for (relative, bytes) in &fixture.blobs[1..] {
        writer
            .append_entry_bytes(&blob_archive_path(relative), bytes)
            .await
            .unwrap();
    }
    writer.append_manifest(&manifest).await.unwrap();
    let archive = writer.finish().await.unwrap();
    Box::pin(assert_rejected(&dir, "blob-before-tables", &archive)).await;
}

#[tokio::test]
async fn import_sqlite_archive_reads_compatible_manifest_versions_and_rejects_incompatible() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Box::pin(fixture()).await;
    let tables = render_tables(&fixture);
    let base_manifest = render_manifest(&fixture, &tables, &fixture.blobs);

    // A pre-78 rolling archive is refused: current readers no longer carry
    // the compatibility fallbacks its reader floor promises. The archive
    // writer refuses to emit this manifest, so write its JSON raw.
    let mut pre_floor = serde_json::to_value(&base_manifest).unwrap();
    pre_floor["meta"]["min_reader_version"] =
        json!(neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION - 1);
    let archive = write_archive_with_raw_manifest(
        &tables,
        &fixture.blobs,
        &serde_json::to_vec(&pre_floor).unwrap(),
    )
    .await;
    let target = target_path(&dir, "pre-floor");
    let error = Box::pin(import_sqlite_archive(
        &target,
        archive.as_slice(),
        Id::new(),
        "host:pre-floor-owner-subject",
        "Owner",
    ))
    .await
    .unwrap_err();
    assert!(
        matches!(error, TransferError::InvalidArchive(_)),
        "unexpected error: {error}"
    );
    assert!(error.to_string().contains("min_reader_version"), "{error}");
    assert!(!target.exists(), "a refused import leaves no Space home");

    // The schema 78 reader floor imports, retires the legacy projection
    // markers, and accepts a forward-compatible manifest version.
    let mut floor = base_manifest.clone();
    floor.meta.min_reader_version = neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION;
    floor.meta.hot_state_manifest_version = "33".to_owned();
    let archive = Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &fixture.blobs,
        &floor,
    ))
    .await;
    let target = target_path(&dir, "reader-floor");
    Box::pin(import_sqlite_archive(
        &target,
        archive.as_slice(),
        Id::new(),
        "host:reader-floor-owner-subject",
        "Owner",
    ))
    .await
    .unwrap();
    let db_path = target.join("db").join("neha.sqlite3");
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
        .await
        .unwrap();
    let marker_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM meta \
         WHERE key IN ('hot_state_manifest_version', 'projection_seq')",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        marker_count, 0,
        "schema 78 import retires legacy projection markers"
    );
    let min_reader: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        min_reader,
        neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION.to_string()
    );
    conn.close().await.unwrap();
    cleanup_sqlite_space_dir(&target);

    // The schema 79 N-1 reader retires the legacy projection markers, so a
    // compatible manifest at that reader floor imports without signing them.
    let mut retired = base_manifest.clone();
    retired.meta.min_reader_version = neha_record_sql::schema::SCHEMA_VERSION - 1;
    let archive = Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &fixture.blobs,
        &retired,
    ))
    .await;
    let target = target_path(&dir, "retired-markers");
    Box::pin(import_sqlite_archive(
        &target,
        archive.as_slice(),
        Id::new(),
        "host:retired-owner-subject",
        "Owner",
    ))
    .await
    .unwrap();
    let db_path = target.join("db").join("neha.sqlite3");
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
        .await
        .unwrap();
    let marker_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM meta \
         WHERE key IN ('hot_state_manifest_version', 'projection_seq')",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        marker_count, 0,
        "schema 79 import retires legacy projection markers"
    );
    let min_reader: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        min_reader,
        (neha_record_sql::schema::SCHEMA_VERSION - 1).to_string()
    );
    conn.close().await.unwrap();
    cleanup_sqlite_space_dir(&target);

    // Older, non-canonical, malformed, and empty markers are rejected with
    // stable archive errors.
    for (case, marker, expected_error) in [
        (
            "manifest-31",
            "31",
            "manifest hot_state_manifest_version is not supported by this build",
        ),
        (
            "manifest-leading-zero",
            "032",
            "manifest hot_state_manifest_version is not supported by this build",
        ),
        (
            "manifest-empty",
            "",
            "manifest hot_state_manifest_version is not a decimal version",
        ),
        (
            "manifest-broken",
            "broken",
            "manifest hot_state_manifest_version is not a decimal version",
        ),
    ] {
        let mut json = serde_json::to_value(&base_manifest).unwrap();
        json["meta"]["hot_state_manifest_version"] = json!(marker);
        let archive = write_archive_with_raw_manifest(
            &tables,
            &fixture.blobs,
            &serde_json::to_vec(&json).unwrap(),
        )
        .await;
        let target = target_path(&dir, case);
        let error = Box::pin(import_sqlite_archive(
            &target,
            archive.as_slice(),
            Id::new(),
            "host:owner-subject",
            "Owner",
        ))
        .await
        .expect_err(case);
        assert!(
            matches!(&error, TransferError::InvalidArchive(message) if message.contains(expected_error)),
            "{case}: unexpected error {error:?}"
        );
        assert!(
            !target.exists(),
            "{case}: rejected import left a Space home"
        );
    }

    // A manifest omitting the marker field is rejected as invalid JSON.
    let mut json = serde_json::to_value(&base_manifest).unwrap();
    json["meta"]
        .as_object_mut()
        .unwrap()
        .remove("hot_state_manifest_version");
    let archive = write_archive_with_raw_manifest(
        &tables,
        &fixture.blobs,
        &serde_json::to_vec(&json).unwrap(),
    )
    .await;
    let target = target_path(&dir, "manifest-missing");
    let error = Box::pin(import_sqlite_archive(
        &target,
        archive.as_slice(),
        Id::new(),
        "host:owner-subject",
        "Owner",
    ))
    .await
    .expect_err("missing manifest marker");
    assert!(
        matches!(&error, TransferError::InvalidArchive(message) if message.contains("hot_state_manifest_version")),
        "missing marker: {error:?}"
    );
    assert!(!target.exists(), "missing marker import left a Space home");
}

#[tokio::test]
async fn import_sqlite_archive_rejects_bad_rows_and_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = Box::pin(fixture()).await;

    fixture.rows.get_mut("messages").unwrap()[0]["seq"] = json!("not-an-integer");
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "wrong-json-type", &archive)).await;
    fixture.rows.get_mut("messages").unwrap()[0]["seq"] = json!(7);

    fixture.rows.get_mut("messages").unwrap()[0]["extra"] = json!(true);
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "unknown-column", &archive)).await;
    fixture.rows.get_mut("messages").unwrap()[0]
        .as_object_mut()
        .unwrap()
        .remove("extra");

    fixture.rows.get_mut("space_settings").unwrap()[0]["limits_json"] =
        json!("{\"max_concurrent_runs_per_bot\":0}");
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "limits-out-of-range", &archive)).await;
    for (name, raw) in [
        (
            "limits-runs-over-range",
            "{\"max_concurrent_runs_per_bot\":65}",
        ),
        (
            "limits-subagents-over-range",
            "{\"max_concurrent_subagents\":65}",
        ),
        (
            "limits-automations-over-range",
            "{\"automations_concurrent\":101}",
        ),
    ] {
        fixture.rows.get_mut("space_settings").unwrap()[0]["limits_json"] = json!(raw);
        let archive = Box::pin(build_archive(&fixture)).await;
        Box::pin(assert_rejected(&dir, name, &archive)).await;
    }
    fixture.rows.get_mut("space_settings").unwrap()[0]["limits_json"] =
        json!("{\"max_concurrent_runs_per_bot\":4,\"unknown\":1}");
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "limits-unknown-field", &archive)).await;
    fixture.rows.get_mut("space_settings").unwrap()[0]["limits_json"] = json!("not json");
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "limits-malformed", &archive)).await;
    fixture.rows.get_mut("space_settings").unwrap()[0]["limits_json"] = json!(null);

    fixture.rows.get_mut("space_users").unwrap()[0]["role"] = json!("member");
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "no-owner", &archive)).await;
    fixture.rows.get_mut("space_users").unwrap()[0]["role"] = json!("owner");

    fixture.rows.get_mut("space_users").unwrap()[1]["role"] = json!("owner");
    let archive = Box::pin(build_archive(&fixture)).await;
    Box::pin(assert_rejected(&dir, "two-owners", &archive)).await;
    fixture.rows.get_mut("space_users").unwrap()[1]["role"] = json!("admin");

    // Corrupt blob bytes while the manifest still describes the original.
    let tables = render_tables(&fixture);
    let manifest = render_manifest(&fixture, &tables, &fixture.blobs);
    let mut tampered = fixture.blobs.clone();
    tampered[0].1 = b"tampered".to_vec();
    let archive = Box::pin(write_archive(&tables, EXPORT_TABLES, &tampered, &manifest)).await;
    Box::pin(assert_rejected(&dir, "corrupt-blob", &archive)).await;

    let mut tampered_plugin = fixture.blobs.clone();
    tampered_plugin[2].1 = b"not a plugin archive".to_vec();
    let archive = Box::pin(write_archive(
        &tables,
        EXPORT_TABLES,
        &tampered_plugin,
        &manifest,
    ))
    .await;
    Box::pin(assert_rejected(&dir, "corrupt-plugin", &archive)).await;
}

#[tokio::test]
async fn import_sqlite_archive_rejects_malformed_streams_and_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Box::pin(fixture()).await;
    let valid = Box::pin(build_archive(&fixture)).await;

    let archive = &valid[..valid.len() - 16];
    Box::pin(assert_rejected(&dir, "truncated", archive)).await;

    Box::pin(assert_rejected(&dir, "no-manifest", &raw_tar_gz(&[]))).await;
    let archive = raw_tar_gz(&[("data/secrets.jsonl", b'0', b"")]);
    Box::pin(assert_rejected(&dir, "unknown-table", &archive)).await;
    let archive = raw_tar_gz(&[
        ("data/messages.jsonl", b'0', b""),
        ("data/messages.jsonl", b'0', b""),
    ]);
    Box::pin(assert_rejected(&dir, "duplicate-entry", &archive)).await;
    let archive = raw_tar_gz(&[("data/messages.jsonl", b'2', b"")]);
    Box::pin(assert_rejected(&dir, "symlink-entry", &archive)).await;
    let archive = raw_tar_gz(&[("data/../messages.jsonl", b'0', b"")]);
    Box::pin(assert_rejected(&dir, "traversal-entry", &archive)).await;

    // Invalid owner inputs are rejected before creating a target.
    let target = target_path(&dir, "bad-owner-name");
    let error = Box::pin(import_sqlite_archive(
        &target,
        valid.as_slice(),
        Id::new(),
        "host:subject",
        "   ",
    ))
    .await
    .unwrap_err();
    assert!(matches!(error, TransferError::InvalidDestination(_)));
    assert!(!target.exists());

    // An existing target is refused without changing it.
    let target = target_path(&dir, "existing");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep"), b"keep").unwrap();
    let error = Box::pin(import_sqlite_archive(
        &target,
        valid.as_slice(),
        Id::new(),
        "host:subject",
        "Owner",
    ))
    .await
    .unwrap_err();
    assert!(matches!(error, TransferError::InvalidDestination(_)));
    assert_eq!(std::fs::read(target.join("keep")).unwrap(), b"keep");
    assert_eq!(
        std::fs::read_dir(&target).unwrap().count(),
        1,
        "the existing target must not gain import files"
    );
}

#[tokio::test]
async fn import_sqlite_archive_rejects_unsafe_bot_workspace_dir() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = Box::pin(fixture()).await;
    for (label, unsafe_name) in [
        ("workspace-traversal", "../escape"),
        ("workspace-absolute", "/tmp/escape"),
        ("workspace-separator", "a/b"),
        ("workspace-empty", ""),
        ("workspace-reserved", "CON"),
    ] {
        fixture.rows.get_mut("bots").unwrap()[0]["workspace_dir"] = json!(unsafe_name);
        let archive = Box::pin(build_archive(&fixture)).await;
        Box::pin(assert_rejected(&dir, label, &archive)).await;
    }
}

#[tokio::test]
async fn import_sqlite_archive_requires_referenced_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Box::pin(fixture()).await;
    let cases = [
        (
            "missing-skill-ref-blob",
            content_blob_path(&fixture.skill_ref_sha).unwrap(),
        ),
        (
            "missing-content-blob",
            content_blob_path(&fixture.content_sha).unwrap(),
        ),
        (
            "missing-plugin-blob",
            plugin_blob_path(&fixture.plugin_digest).unwrap(),
        ),
    ];
    for (label, omitted) in cases {
        let mut trimmed = fixture.clone();
        trimmed.blobs.retain(|(relative, _)| relative != &omitted);
        let archive = Box::pin(build_archive(&trimmed)).await;
        Box::pin(assert_rejected(&dir, label, &archive)).await;
    }
}

#[tokio::test]
async fn import_sqlite_archive_rejects_oversized_buffered_tables() {
    let dir = tempfile::tempdir().unwrap();
    let original = Box::pin(fixture()).await;
    for (table, cap, label) in [
        ("accounts", MAX_IMPORT_ACCOUNTS, "too-many-accounts"),
        (
            "space_users",
            MAX_IMPORT_SPACE_USERS,
            "too-many-space-users",
        ),
    ] {
        let mut fixture = original.clone();
        {
            let rows = fixture.rows.get_mut(table).unwrap();
            let template = rows[0].clone();
            while rows.len() <= cap {
                rows.push(template.clone());
            }
        }
        let archive = Box::pin(build_archive(&fixture)).await;
        Box::pin(assert_rejected(&dir, label, &archive)).await;
    }
}

#[tokio::test]
async fn import_sqlite_archive_rejects_wrong_recorded_blob_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let original = Box::pin(fixture()).await;
    for (table, label) in [
        ("files", "wrong-file-size"),
        ("file_scopes", "wrong-file-scope-size"),
        ("pages", "wrong-page-size"),
        ("page_versions", "wrong-page-version-size"),
    ] {
        let mut fixture = original.clone();
        {
            let row = fixture.rows.get_mut(table).unwrap().first_mut().unwrap();
            let size = row["size"].as_i64().unwrap();
            row["size"] = json!(size + 1);
        }
        let archive = Box::pin(build_archive(&fixture)).await;
        Box::pin(assert_rejected(&dir, label, &archive)).await;
    }
}

#[tokio::test]
async fn import_sqlite_archive_rejects_unreferenced_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let original = Box::pin(fixture()).await;

    let mut with_content = original.clone();
    let extra_content = b"unreferenced content blob";
    let extra_sha = sha256_hex(extra_content);
    with_content.blobs.push((
        content_blob_path(&extra_sha).unwrap(),
        extra_content.to_vec(),
    ));
    let archive = Box::pin(build_archive(&with_content)).await;
    Box::pin(assert_rejected(&dir, "unreferenced-content-blob", &archive)).await;

    let mut plugin_files = BTreeMap::new();
    plugin_files.insert("extra.json".to_owned(), b"{}".to_vec());
    let extra_digest = plugins::digest(&plugin_files);
    let extra_archive = plugins::encode_stored_archive(&plugin_files).unwrap();
    let mut with_plugin = original.clone();
    with_plugin
        .blobs
        .push((plugin_blob_path(&extra_digest).unwrap(), extra_archive));
    let archive = Box::pin(build_archive(&with_plugin)).await;
    Box::pin(assert_rejected(&dir, "unreferenced-plugin-blob", &archive)).await;
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;
    use neha_blob::blobs::Blobs;
    use neha_record_sql::postgres::test_pool_shared_space;
    use neha_space::config::Storage;
    use neha_space::test_support::postgres::test_database_url;
    use neha_space::transfer::{cleanup_postgres_space_rows, import_postgres_archive};

    async fn scoped_meta(conn: &mut sqlx::PgConnection) -> HashMap<String, String> {
        sqlx::query("SELECT key, value FROM meta ORDER BY key")
            .fetch_all(&mut *conn)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.get::<String, _>("key"), row.get::<String, _>("value")))
            .collect()
    }

    async fn assert_no_old_machine_refs_pg(
        conn: &mut sqlx::postgres::PgConnection,
        needles: &[&str],
    ) {
        let columns: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.relname::text, a.attname::text \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid \
             WHERE n.nspname = current_schema() \
               AND c.relname = ANY($1) \
               AND c.relkind IN ('r', 'p') \
               AND a.attnum > 0 \
               AND NOT a.attisdropped \
             ORDER BY c.relname, a.attnum",
        )
        .bind(EXPORT_TABLES)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        for (table, column) in columns {
            for needle in needles {
                let query = format!(
                    "SELECT COUNT(*) FROM \"{table}\" WHERE strpos(CAST(\"{column}\" AS TEXT), $1) > 0"
                );
                let hits: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
                    .bind(needle)
                    .fetch_one(&mut *conn)
                    .await
                    .unwrap();
                assert_eq!(
                    hits, 0,
                    "{table}.{column} still contains source machine reference {needle:?}"
                );
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn import_postgres_archive_writes_scoped_rows_blobs_and_cleans_up() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL import test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let fixture = Box::pin(fixture()).await;
        let archive = Box::pin(build_archive(&fixture)).await;
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let blobs_dir = directory.path().join("blobs");
        let blobs = Blobs::open(&blobs_dir, &Storage::Local).unwrap();
        let space = Id::new();
        let owner_subject = "neha-host:postgres-owner-subject";
        let summary = Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            archive.as_slice(),
            space,
            owner_subject,
            "Owner",
        ))
        .await
        .unwrap();
        assert_eq!(summary.tables, EXPORT_TABLES.len());
        assert_eq!(summary.rows, fixture.row_count());
        assert_eq!(summary.blobs, fixture.blobs.len());
        assert_eq!(summary.owner_account_id, fixture.ids.owner);
        assert_eq!(summary.source_space_id, fixture.ids.source_space);

        assert_eq!(
            blobs.get(&fixture.content_sha).await.unwrap(),
            CONTENT_BYTES
        );
        assert_eq!(blobs.get(&fixture.page_sha).await.unwrap(), PAGE_BYTES);
        assert_eq!(
            blobs.get(&fixture.skill_script_sha).await.unwrap(),
            SKILL_SCRIPT_BYTES
        );
        assert_eq!(
            blobs.get(&fixture.skill_ref_sha).await.unwrap(),
            SKILL_REF_BYTES
        );
        assert_eq!(
            blobs.get(&fixture.skill_asset_sha).await.unwrap(),
            SKILL_ASSET_BYTES
        );
        assert_eq!(
            blobs
                .get_plugin_archive(&fixture.plugin_digest)
                .await
                .unwrap(),
            fixture.plugin_archive
        );

        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let meta = scoped_meta(&mut tx).await;
        assert_eq!(meta.get("floor_seq").map(String::as_str), Some("20"));
        for key in [
            "projection_seq",
            "hot_state_manifest_version",
            "max_authority_kind_version",
        ] {
            assert!(
                !meta.contains_key(key),
                "a schema-78 PostgreSQL import must not write retired marker {key}"
            );
        }
        assert_eq!(
            meta.get("space_scope").map(String::as_str),
            Some(space.to_string().as_str())
        );
        assert!(!meta.contains_key("used_bot_workspace_dirs"));
        let computer_id: String = sqlx::query_scalar("SELECT computer_id FROM computers")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let reservations: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT computer_id, folder_name, owner_bot_id \
             FROM bot_workspace_dir_reservations ORDER BY folder_name",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            reservations,
            vec![
                (
                    computer_id.clone(),
                    "buddy".to_owned(),
                    Some(fixture.ids.bot_member.to_string()),
                ),
                (computer_id.clone(), "old-bot-folder".to_owned(), None,),
                (
                    computer_id.clone(),
                    "scout".to_owned(),
                    Some(fixture.ids.bot_owner.to_string()),
                ),
            ],
            "import writes live Bot owners and historical tombstones into the schema 70 table"
        );
        let tombstones: Vec<(String, String, String, String, String, String, i64)> =
            sqlx::query_as(
                "SELECT bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq \
                 FROM memory_tombstones WHERE space_id = $1::uuid",
            )
            .bind(*space.as_uuid())
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            tombstones,
            vec![(
                fixture.ids.bot_owner.to_string(),
                "owner".to_owned(),
                String::new(),
                fixture.ids.owner.to_string(),
                sha256_hex(b"remember harbor"),
                "remember harbor".to_owned(),
                17_i64,
            )],
            "memory tombstones travel with the archive while events stay stripped"
        );
        assert!(!meta.contains_key("last_seq"));
        assert!(!meta.contains_key("rebuild_cursor"));
        let last_seq: i64 = sqlx::query_scalar("SELECT last_seq FROM space_cursors")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(last_seq, 20);
        let wakeups: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_next_wakeups")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(wakeups, 0);
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(events, 0);
        let pins: Vec<(String, String, String, String, i64)> = sqlx::query_as(
            "SELECT user_id, scope_id, item_kind, item_id, pinned_at FROM library_pins",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            pins,
            vec![(
                fixture.ids.owner.to_string(),
                fixture.ids.bot_owner.to_string(),
                "page".to_owned(),
                id(91).to_string(),
                1_700_000_000_000_000_i64,
            )]
        );
        let exceptions: Vec<(String, String, String, String, i64, i64)> = sqlx::query_as(
            "SELECT user_id, id, effect, text, enabled::BIGINT, created_at FROM approval_exceptions",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            exceptions,
            vec![(
                fixture.ids.owner.to_string(),
                "01890000-0000-7000-8000-0000000000e1".to_owned(),
                "ask".to_owned(),
                "Confirm transfers".to_owned(),
                1,
                1_700_000_000_000_001_i64,
            )]
        );
        let labs: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
            "SELECT scope, user_id, flag_key, enabled::BIGINT, updated_seq FROM labs_overrides \
             ORDER BY scope ASC, user_id ASC, flag_key ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            labs,
            vec![
                (
                    "space".to_owned(),
                    String::new(),
                    "retired_space_lab".to_owned(),
                    1,
                    7,
                ),
                (
                    "user".to_owned(),
                    fixture.ids.owner.to_string(),
                    "retired_user_lab".to_owned(),
                    0,
                    8,
                ),
            ]
        );
        let locales: Vec<(String, String, i64)> =
            sqlx::query_as("SELECT user_id, locale, updated_at FROM user_locales")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(
            locales,
            vec![(
                fixture.ids.owner.to_string(),
                "zh-CN".to_owned(),
                1_700_000_000_000_002_i64,
            )]
        );
        let watermarks: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT user_id, seen_seq::BIGINT, seen_at::BIGINT FROM digest_watermarks \
             ORDER BY user_id ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            watermarks,
            vec![(
                fixture.ids.owner.to_string(),
                12_i64,
                1_700_000_000_000_003_i64,
            )]
        );
        for table in [
            "space_secrets",
            "vault_values",
            "space_master_keys",
            "computer_grants",
            "channel_delivered_cards",
            "channel_missed_notices",
        ] {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "{table} must stay empty");
        }

        let accounts: Vec<(String, String, String, i64, String)> = sqlx::query_as(
            "SELECT id, display_name, password_hash, is_admin, role FROM accounts ORDER BY id",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let owner_row = accounts
            .iter()
            .find(|row| row.0 == fixture.ids.owner.to_string())
            .unwrap();
        assert_eq!(owner_row.1, "Owner");
        assert_eq!(owner_row.2, "!");
        assert_eq!(owner_row.3, 1);
        assert_eq!(owner_row.4, "owner");
        let member_row = accounts
            .iter()
            .find(|row| row.0 == fixture.ids.member.to_string())
            .unwrap();
        assert_eq!(member_row.1, "Bob");
        assert_eq!(member_row.2, "!");
        assert_eq!(member_row.3, 0);
        assert_eq!(member_row.4, "member");

        let identities: Vec<(String, String, String)> =
            sqlx::query_as("SELECT account_id, issuer, subject FROM account_identities")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(identities.len(), 1);
        assert_eq!(identities[0].0, fixture.ids.owner.to_string());
        assert_eq!(identities[0].1, "neha-host");
        assert_eq!(identities[0].2, owner_subject);

        let users: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT user_id, display_name, role, authenticator::bigint FROM space_users ORDER BY user_id",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let owner_user = users
            .iter()
            .find(|row| row.0 == fixture.ids.owner.to_string())
            .unwrap();
        assert_eq!(owner_user.1, "Owner");
        assert_eq!(owner_user.2, "owner");
        assert_eq!(owner_user.3, 0);
        let member_user = users
            .iter()
            .find(|row| row.0 == fixture.ids.member.to_string())
            .unwrap();
        assert_eq!(member_user.1, "Bob");
        assert_eq!(member_user.2, "member");
        assert_eq!(member_user.3, 0);

        let sealed: Option<String> = sqlx::query_scalar("SELECT sealed_id FROM vault_entries")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(sealed, None);
        let paused: i64 = sqlx::query_scalar("SELECT paused::bigint FROM standing_works")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(paused, 1);
        let run_status: String = sqlx::query_scalar("SELECT status FROM runs")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(run_status, "cancelled");
        let chat: ChatWorkPlanRow = sqlx::query_as(
            "SELECT status, active_run_id, plan_json, waiting_json, work_plan_json, \
             work_plan_updated_at FROM chats WHERE chat_id = $1",
        )
        .bind(fixture.ids.chat_owner.to_string())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(chat.0, "idle");
        assert_eq!(chat.1, None);
        assert_eq!(chat.2, None);
        assert_eq!(chat.3, None);
        assert_eq!(chat.4, None);
        assert_eq!(chat.5, None);
        let question: (i64, i64) =
            sqlx::query_as("SELECT expired::bigint, closed::bigint FROM questions")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(question, (0, 1));
        let group: (String, String) = sqlx::query_as("SELECT status, active_runs_json FROM groups")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(group.0, "idle");
        assert_eq!(group.1, "[]");
        let action: RunActionRow = sqlx::query_as(
            "SELECT finished::bigint, status, output, truncated::bigint, omitted_bytes::bigint, \
                 error, shell_json, image_sha256, screenshot_generation::bigint FROM run_actions",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(action.0, 1);
        assert_eq!(action.1, "unknown");
        assert_eq!(action.2, "");
        assert_eq!(action.3, 0);
        assert_eq!(action.4, 0);
        assert_eq!(action.5, None);
        assert_eq!(action.6, None);
        assert_eq!(action.7, None);
        assert_eq!(action.8, None);
        let task: (String, Option<String>, Option<String>) =
            sqlx::query_as("SELECT state, active_run_id, claimed_by_id FROM tasks")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(task, ("ready".to_owned(), None, None));
        let thread: (String, Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT last_run_status, plan_json, plan_updated_at, plan_updated_by FROM threads",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(thread, ("idle".to_owned(), None, None, None));
        let vault_rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT entry_id, sealed_id FROM vault_entries ORDER BY entry_id")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(vault_rows.len(), 1);
        assert_eq!(vault_rows[0].0, fixture.ids.vault_entry.to_string());
        assert_eq!(vault_rows[0].1, None);

        let computers: Vec<ComputerRow> =
            sqlx::query_as(
                "SELECT computer_id, owner_id, kind, workspace, name, sharing, is_space::bigint FROM computers",
            )
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(computers.len(), 1);
        let computer = &computers[0];
        let new_computer_id: Id = computer.0.parse().unwrap();
        assert_eq!(computer.1, fixture.ids.owner.to_string());
        assert_eq!(computer.2, "hosted");
        assert_eq!(computer.3, None);
        assert_eq!(computer.4, "Space Computer");
        assert_eq!(computer.5, "shared");
        assert_eq!(computer.6, 1);
        assert_ne!(new_computer_id, fixture.ids.old_local);
        assert_ne!(new_computer_id, fixture.ids.old_ssh);
        let bot_computers: Vec<String> =
            sqlx::query_scalar("SELECT computer_id FROM bots ORDER BY bot_id")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(bot_computers.len(), 2);
        assert!(
            bot_computers
                .iter()
                .all(|computer| computer == &new_computer_id.to_string())
        );
        let bot_access: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT full_access::bigint, grants_json, read_grants_json, computer_access_json FROM bots",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(bot_access.len(), 2);
        for (full_access, grants, read_grants, computer_access) in &bot_access {
            assert_eq!(*full_access, 0);
            assert_eq!(grants, "[]");
            assert_eq!(read_grants, "[]");
            assert_eq!(computer_access, "{}");
        }
        let order: String = sqlx::query_scalar("SELECT computer_order_json FROM space_settings")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let order_ids: Vec<Id> = serde_json::from_str(&order).unwrap();
        assert_eq!(order_ids, vec![new_computer_id]);

        let new_id_text = new_computer_id.to_string();
        let run: RunReferenceRow =
            sqlx::query_as("SELECT computer_id, cwd, access_json, status FROM runs")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(run.0.as_deref(), Some(new_id_text.as_str()));
        assert_eq!(run.1, None);
        assert_eq!(run.2, None);
        assert_eq!(run.3, "cancelled");
        let cwd_writable: i64 = sqlx::query_scalar("SELECT cwd_writable::bigint FROM runs")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(cwd_writable, 0);
        let action_refs: ActionReferenceRow =
            sqlx::query_as("SELECT computer_id, script_sha256, image_sha256 FROM run_actions")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(action_refs.0.as_deref(), Some(new_id_text.as_str()));
        assert_eq!(
            action_refs.1.as_deref(),
            Some(fixture.skill_script_sha.as_str())
        );
        assert_eq!(action_refs.2, None);
        let (card_json, approval_expired): (String, i64) =
            sqlx::query_as("SELECT card_json, expired::bigint FROM approvals")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(approval_expired, 1);
        let card: Value = serde_json::from_str(&card_json).unwrap();
        assert_eq!(card["computer"], json!(new_id_text));
        for key in [
            "transfer_from",
            "cwd",
            "grant_folder",
            "read_grant_folder",
            "ssh_settings",
            "transfer_from_settings",
            "lasting_scope",
            "lasting_scope_display",
        ] {
            assert!(
                card.get(key).is_some_and(Value::is_null),
                "approval card {key} must be cleared"
            );
        }
        assert_eq!(card["script_sha256"], json!(fixture.skill_script_sha));
        assert!(!card_json.contains("/old/"));
        let rules: Vec<RuleRow> = sqlx::query_as(
            "SELECT rule_id, computer_id, app_computer_id, path_prefix FROM approval_rules ORDER BY rule_id",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].0, fixture.ids.rule_home.to_string());
        assert_eq!(rules[0].1, None);
        assert_eq!(rules[0].2, None);
        assert_eq!(rules[0].3, None);
        let skills: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM skills")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(skills, 1);
        let old_local = fixture.ids.old_local.to_string();
        let old_ssh = fixture.ids.old_ssh.to_string();
        assert_no_old_machine_refs_pg(
            &mut tx,
            &[
                old_local.as_str(),
                old_ssh.as_str(),
                "/old/ada/workspace",
                "/srv/old",
            ],
        )
        .await;

        let authors: Vec<(String, String)> =
            sqlx::query_as("SELECT message_id, author FROM messages ORDER BY message_id")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert!(authors.contains(&(
            fixture.ids.msg_owner.to_string(),
            fixture.ids.owner.to_string()
        )));
        assert!(authors.contains(&(
            fixture.ids.msg_member.to_string(),
            fixture.ids.member.to_string()
        )));

        // Row Level Security scopes every imported row to the new Space.
        let other = Id::new();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(other.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let other_bots: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(other_bots, 0);
        tx.rollback().await.unwrap();

        // The imported Space opens and hydrates its record.
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        {
            let shared = projected.shared_state();
            let state = shared.read().unwrap();
            assert_eq!(state.users.len(), 2);
            assert_eq!(state.users[&fixture.ids.owner].role, Role::Owner);
            assert_eq!(state.users[&fixture.ids.member].role, Role::Member);
            assert!(!state.users[&fixture.ids.member].authenticator);
            assert_eq!(state.computers.len(), 1);
            let computer = state.computers.values().next().unwrap();
            assert_eq!(computer.id, new_computer_id);
            assert_eq!(computer.owner, fixture.ids.owner);
            assert_eq!(computer.kind, "hosted");
            assert!(computer.space);
            assert_eq!(computer.name, "Space Computer");
            assert_eq!(state.computer_order, vec![new_computer_id]);
            assert!(
                state
                    .bots
                    .values()
                    .all(|bot| bot.computer == new_computer_id)
            );
            assert_eq!(state.automation.len(), 1);
            assert!(state.automation[&fixture.ids.work].paused);
        }
        drop(projected);
        let record = Arc::try_unwrap(record).ok().expect("single record handle");
        record.close().await.unwrap();

        // Cleanup is scoped and idempotent.
        cleanup_postgres_space_rows(&pool, Id::new()).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let bots_still: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(bots_still, 2);
        tx.rollback().await.unwrap();

        cleanup_postgres_space_rows(&pool, space).await.unwrap();
        cleanup_postgres_space_rows(&pool, space).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        for table in
            EXPORT_TABLES
                .iter()
                .copied()
                .chain(["meta", "space_cursors", "space_next_wakeups"])
        {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "{table} must be clean after cleanup");
        }
        tx.commit().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn import_postgres_archive_refuses_existing_space_rows() {
        let Some(url) = test_database_url() else {
            eprintln!(
                "skipping PostgreSQL pre-existing row test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let fixture = Box::pin(fixture()).await;
        let archive = Box::pin(build_archive(&fixture)).await;
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let blobs = Blobs::open(&directory.path().join("blobs"), &Storage::Local).unwrap();
        let space = Id::new();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, 'preexisting', 'keep')")
            .bind(*space.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let error = Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            archive.as_slice(),
            space,
            "host:subject",
            "Owner",
        ))
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidDestination(_)),
            "{error}"
        );
        assert!(
            blobs.get(&fixture.content_sha).await.is_err(),
            "a refused import must not upload blobs"
        );

        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let meta: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM meta ORDER BY key")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(
            meta,
            vec![("preexisting".to_owned(), "keep".to_owned())],
            "pre-existing rows must survive the refused import"
        );
        for table in EXPORT_TABLES
            .iter()
            .copied()
            .chain(["space_cursors", "space_next_wakeups"])
        {
            if table == "meta" {
                continue;
            }
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "{table} must stay empty after refusal");
        }
        sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'preexisting'")
            .bind(*space.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_postgres_import_rejects_wrong_blob_size_and_cleans_up() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL wrong-size test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let mut fixture = Box::pin(fixture()).await;
        let page = fixture.rows.get_mut("pages").unwrap().first_mut().unwrap();
        page["size"] = json!(PAGE_BYTES.len() as i64 + 1);
        let archive = Box::pin(build_archive(&fixture)).await;
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let blobs = Blobs::open(&directory.path().join("blobs"), &Storage::Local).unwrap();
        let space = Id::new();
        let error = Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            archive.as_slice(),
            space,
            "host:subject",
            "Owner",
        ))
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidArchive(_)),
            "unexpected error: {error}"
        );
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        for table in
            EXPORT_TABLES
                .iter()
                .copied()
                .chain(["meta", "space_cursors", "space_next_wakeups"])
        {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "{table} must be empty after wrong-size failure");
        }
        tx.commit().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_postgres_import_rolls_back_and_cleans_up_rows() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL import failure test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let fixture = Box::pin(fixture()).await;
        let tables = render_tables(&fixture);
        let mut manifest = render_manifest(&fixture, &tables, &fixture.blobs);
        let messages_entry = manifest
            .tables
            .iter_mut()
            .find(|table| table.name == "messages")
            .unwrap();
        messages_entry.sha256 = "0".repeat(64);
        let archive = Box::pin(write_archive(
            &tables,
            EXPORT_TABLES,
            &fixture.blobs,
            &manifest,
        ))
        .await;
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let blobs = Blobs::open(&directory.path().join("blobs"), &Storage::Local).unwrap();
        let space = Id::new();
        let error = Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            archive.as_slice(),
            space,
            "host:subject",
            "Owner",
        ))
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidArchive(_)));
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        for table in
            EXPORT_TABLES
                .iter()
                .copied()
                .chain(["meta", "space_cursors", "space_next_wakeups"])
        {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "{table} must have no rows after a failed import");
        }
        tx.commit().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cleanup_postgres_space_rows_removes_all_space_tables_including_events_and_leases() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL full cleanup test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let other = Id::new();
        for target in [space, other] {
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(target.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            let uuid = *target.as_uuid();
            sqlx::query(
                "INSERT INTO space_master_keys (space_id, ciphertext, created_at) \
                 VALUES ($1, $2, 1)",
            )
            .bind(uuid)
            .bind(&b"wrapped-key"[..])
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_leases \
                 (space_id, owner_id, owner_pod_id, fencing_token, heartbeat_at, draining) \
                 VALUES ($1, $2, NULL, 2, now(), false)",
            )
            .bind(uuid)
            .bind(*Id::new().as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_secrets (space_id, name, ciphertext, updated_at) \
                 VALUES ($1, 'provider:test', $2, 1)",
            )
            .bind(uuid)
            .bind(&b"secret-bytes"[..])
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_worker_cleanups (space_id, epoch, keep_data, created_at) \
                 VALUES ($1, 1, false, 1)",
            )
            .bind(uuid)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO events \
                 (space_id, seq, kind, class, version, at, author, data) \
                 VALUES ($1, 1, 'test', 'business', 1, 1, 'system', '{}')",
            )
            .bind(uuid)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, 'space_scope', $2)")
                .bind(uuid)
                .bind(target.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, 'msg-1', 'chat-1', 'user-1', 'hello', 'hello', 1, 1, \
                  '[]', '[]', 0, 0)",
            )
            .bind(uuid)
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        cleanup_postgres_space_rows(&pool, space).await.unwrap();

        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        for &table in neha_record_sql::postgres::SPACE_TABLES {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM \"{table}\""
            )))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(count, 0, "{table} must have zero rows after cleanup");
        }
        // Sibling Space rows must survive untouched.
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(other.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        for table in [
            "space_master_keys",
            "space_leases",
            "space_secrets",
            "space_worker_cleanups",
            "events",
            "meta",
            "messages",
        ] {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM \"{table}\""
            )))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(count, 1, "sibling Space row in {table} must survive");
        }
        tx.commit().await.unwrap();
        cleanup_postgres_space_rows(&pool, other).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn postgres_import_batched_over_500_rows_and_mid_blob_failure_cleans_committed_batches() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL batched import test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let mut fixture = Box::pin(fixture()).await;
        // Add 550 extra messages (> 500 batch cap) so multiple short PG batch
        // transactions commit before blob entries start streaming.
        for i in 0..550_u128 {
            let message_id = id(10_000 + i);
            fixture.push_row(
                "messages",
                json!({
                    "message_id": message_id.to_string(),
                    "chat_id": fixture.ids.chat_owner.to_string(),
                    "author": fixture.ids.owner.to_string(),
                    "text": format!("batched message {i}"),
                    "text_folded": format!("batched message {i}"),
                    "at": 3_000_000_i64 + i as i64,
                    "seq": 100 + i as i64,
                    "runs_json": "[]",
                    "mentions_json": "[]",
                    "all_bots": 0,
                    "compacted": 0,
                }),
            );
        }
        let expected_messages = fixture.rows["messages"].len() as i64;
        assert!(expected_messages > 500);
        let good_archive = Box::pin(build_archive(&fixture)).await;
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let blobs = Blobs::open(&directory.path().join("blobs"), &Storage::Local).unwrap();

        // 1. Successful batched import persists all >500 rows and clears the sentinel lease.
        let ok_space = Id::new();
        let summary = Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            good_archive.as_slice(),
            ok_space,
            "host:batched-owner",
            "Batched Owner",
        ))
        .await
        .expect("batched >500-row PG import succeeds");
        assert_eq!(summary.rows, fixture.row_count());
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(ok_space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(count, expected_messages);
        let sentinel_leases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            sentinel_leases, 0,
            "temporary import sentinel lease must be deleted before returning"
        );
        tx.commit().await.unwrap();
        cleanup_postgres_space_rows(&pool, ok_space).await.unwrap();

        // 2. Mid-blob failure AFTER the >500-row batches already committed cleans up every row.
        let tables = render_tables(&fixture);
        let manifest = render_manifest(&fixture, &tables, &fixture.blobs);
        let mut corrupt_blobs = fixture.blobs.clone();
        corrupt_blobs[0].1 = b"corrupted mid-blob bytes".to_vec();
        let broken_archive = Box::pin(write_archive(
            &tables,
            EXPORT_TABLES,
            &corrupt_blobs,
            &manifest,
        ))
        .await;
        let failed_space = Id::new();
        let error = Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            broken_archive.as_slice(),
            failed_space,
            "host:batched-owner",
            "Batched Owner",
        ))
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidArchive(_)),
            "unexpected error: {error}"
        );
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(failed_space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        for &table in neha_record_sql::postgres::SPACE_TABLES {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM \"{table}\""
            )))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(
                count, 0,
                "{table} must have zero rows after mid-blob failure cleans committed batches"
            );
        }
        tx.commit().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn expanded_target_import_bridges_workspace_tombstones_through_reconciliation() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL import test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        // Isolated schema: this test lowers the global reader floor to mimic
        // a physical schema 70 target during a rolling upgrade.
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        let admin = neha_record_sql::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET min_reader_version = 69")
            .execute(&admin)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let fixture = Box::pin(fixture()).await;
        let archive = Box::pin(build_archive(&fixture)).await;
        let blobs = Blobs::open(&directory.path().join("blobs"), &Storage::Local).unwrap();
        let space = Id::new();
        Box::pin(import_postgres_archive(
            &pool,
            &blobs,
            archive.as_slice(),
            space,
            "neha-host:expanded-import-owner",
            "Owner",
        ))
        .await
        .unwrap();

        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let computer_id: String = sqlx::query_scalar("SELECT computer_id FROM computers")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let meta = scoped_meta(&mut tx).await;
        assert_eq!(
            meta.get("workspace_dir_table_seq").map(String::as_str),
            Some("20"),
            "an expanded target import must synchronize the schema 70 table marker"
        );
        assert_eq!(
            meta.get("used_bot_workspace_dirs_complete_seq")
                .map(String::as_str),
            Some("20")
        );
        let flat: Vec<String> =
            serde_json::from_str(meta.get("used_bot_workspace_dirs").unwrap()).unwrap();
        assert!(
            flat.contains(&"old-bot-folder".to_owned()),
            "legacy flat folders must include imported tombstones: {flat:?}"
        );
        let by_computer: HashMap<String, Vec<String>> =
            serde_json::from_str(meta.get("used_bot_workspace_dirs_by_computer").unwrap()).unwrap();
        let mut folders = by_computer.get(&computer_id).unwrap().clone();
        folders.sort();
        assert_eq!(
            folders,
            vec![
                "buddy".to_owned(),
                "old-bot-folder".to_owned(),
                "scout".to_owned()
            ]
        );
        let owners: HashMap<String, HashMap<String, String>> = serde_json::from_str(
            meta.get("used_bot_workspace_dir_owners_by_computer")
                .unwrap(),
        )
        .unwrap();
        let owned = owners.get(&computer_id).unwrap();
        assert_eq!(
            owned.get("buddy").map(String::as_str),
            Some(fixture.ids.bot_member.to_string().as_str())
        );
        assert_eq!(
            owned.get("scout").map(String::as_str),
            Some(fixture.ids.bot_owner.to_string().as_str())
        );
        assert!(
            !owned.contains_key("old-bot-folder"),
            "imported tombstones have no live owner in the legacy owner map"
        );

        // Run the exact reconciliation helper used by schema 70 open() and
        // --contract; it must rebuild from legacy meta + bots without dropping
        // the imported tombstone.
        {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: &mut tx,
                space_id: Some(*space.as_uuid()),
            };
            let rebuilt = neha_record_sql::schema::backfill_workspace_dir_reservations(&mut exec)
                .await
                .unwrap();
            assert_eq!(rebuilt, 3);
        }
        let reservations: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT computer_id, folder_name, owner_bot_id \
             FROM bot_workspace_dir_reservations ORDER BY folder_name",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            reservations,
            vec![
                (
                    computer_id.clone(),
                    "buddy".to_owned(),
                    Some(fixture.ids.bot_member.to_string())
                ),
                (computer_id.clone(), "old-bot-folder".to_owned(), None),
                (
                    computer_id,
                    "scout".to_owned(),
                    Some(fixture.ids.bot_owner.to_string())
                ),
            ],
            "reconciliation must preserve imported tombstones and live owners"
        );
        tx.commit().await.unwrap();
        drop(pool);
        drop(admin);
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
