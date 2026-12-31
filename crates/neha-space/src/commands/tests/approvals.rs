//! Command tests for Approval cards read after their Local Computer is gone.

use super::super::fixtures::{TestSpace, account, bot_view, run_view};
use super::super::*;
use crate::identity::Session;
use neha::record::{BotAccess, ComputerSharing};
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha_record::state::{
    ApprovalView, BoardView, ChatView, GroupView, RunStatus, State, UserView,
};
use serde_json::{Value, json};

const PRIVATE: &str = "/home/ada/private";
const STORED_SUMMARY: &str = "write_file: /home/ada/private/notes.txt (in /home/ada/private)";
const HIDDEN_SUMMARY: &str = "write_file: notes.txt";

struct Fixture {
    space: TestSpace,
    owner: Account,
    member: Account,
    chat_member: Id,
    chat_owner: Id,
    group: Id,
    board: Id,
    approval_chat_member: Id,
    approval_hosted_member: Id,
    approval_chat_owner: Id,
    approval_group: Id,
    approval_board: Id,
}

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

fn user(id: Id, name: &str) -> UserView {
    serde_json::from_value(json!({"id": id, "display_name": name, "role": "member"}))
        .expect("a User view")
}

fn approval(
    approval: Id,
    run: Id,
    bot: Id,
    computer: Id,
    chat: Id,
    acting: Id,
    summary: &str,
) -> ApprovalView {
    serde_json::from_value(json!({
        "approval": approval,
        "run": run,
        "bot": bot,
        "computer": computer,
        "chat": chat,
        "acting": acting,
        "action": Id::new(),
        "index": 0,
        "step": 1,
        "call": "call-1",
        "tool": "write_file",
        "arguments": {"path": "notes.txt", "content": "x"},
        "summary": summary,
        "reason": "rule",
        "ambiguous": false,
        "rule": null,
        "lasting_scope": {"files": {"path": PRIVATE}},
        "lasting_scope_display": {"files": {"path": PRIVATE}},
        "server": null,
        "skill": null,
        "script": null,
        "script_sha256": null,
        "grant_folder": PRIVATE,
        "read_grant_folder": PRIVATE,
        "cwd": PRIVATE,
        "path_style": "posix",
        "cautions": [],
        "decided": null,
        "expires_at": null,
        "review_reason": null,
        "expired": false,
        "seq": neha::seq::Seq::from_i64(1).unwrap(),
    }))
    .expect("an Approval view")
}

fn chat(id: Id, owner: Id, bot: Id) -> ChatView {
    serde_json::from_value(json!({"id": id, "owner": owner, "bot": bot})).expect("a Chat view")
}

fn insert_run(state: &mut State, run: Id, chat: Id, bot: Id, acting: Id, approval: Id) {
    let mut view = run_view(None);
    view.id = run;
    view.chat = chat;
    view.bot = bot;
    view.acting = acting;
    view.status = RunStatus::Waiting;
    view.approval = Some(approval);
    state.runs.insert(run, view);
}

async fn fixture() -> Fixture {
    let space = TestSpace::open().await;
    let owner = account(true);
    let member = account(false);
    let bot = Id::new();
    let local = Id::new();
    let hosted = Id::new();
    let chat_member = Id::new();
    let chat_owner = Id::new();
    let group = Id::new();
    let board = Id::new();
    let approval_chat_member = Id::new();
    let approval_hosted_member = Id::new();
    let approval_chat_owner = Id::new();
    let approval_group = Id::new();
    let approval_board = Id::new();

    let mut seeded_approvals = {
        let mut state = space.plane.state.write().unwrap();
        state
            .users
            .insert(owner.id, user(owner.id, &owner.display_name));
        state
            .users
            .insert(member.id, user(member.id, &member.display_name));
        for (id, kind, workspace, name) in [
            (local, "local", "/home/ada", "Laptop"),
            (hosted, "hosted", "workspaces/hosted", "Hosted"),
        ] {
            state.computers.insert(
                id,
                neha_record::entities::recorded_computer(
                    id,
                    owner.id,
                    kind.to_owned(),
                    workspace.to_owned(),
                    name.to_owned(),
                    ComputerSharing::Shared,
                    false,
                    None,
                    None,
                    None,
                )
                .expect("a Computer view"),
            );
            state.computer_order.push(id);
        }
        let mut bot_view = bot_view();
        bot_view.id = bot;
        bot_view.owner = owner.id;
        bot_view.computer = local;
        bot_view.chat = chat_owner;
        bot_view.access = BotAccess::Named {
            users: vec![member.id],
        };
        state.bots.insert(bot, bot_view.clone());
        state
            .chats
            .insert(chat_member, chat(chat_member, member.id, bot));
        state
            .chats
            .insert(chat_owner, chat(chat_owner, owner.id, bot));
        state.groups.insert(
            group,
            serde_json::from_value::<GroupView>(json!({
                "id": group,
                "owner": owner.id,
                "name": "Team",
                "members": [
                    {"member": {"kind": "user", "id": member.id}, "role": "post"},
                    {"member": {"kind": "bot", "id": bot}, "role": "post"},
                ],
            }))
            .expect("a Group view"),
        );
        state.group_order.push(group);
        state.boards.insert(
            board,
            serde_json::from_value::<BoardView>(json!({
                "board": board,
                "owner": owner.id,
                "name": "Desk",
                "standalone": true,
                "claimants": [],
                "tags": [],
                "created": Timestamp::UNIX_EPOCH,
                "members": [
                    {"member": {"kind": "user", "id": member.id}, "role": "post"},
                    {"member": {"kind": "bot", "id": bot}, "role": "post"},
                ],
            }))
            .expect("a Board view"),
        );

        let mut approvals = Vec::new();
        let mut add = |approval_id, chat_id, acting, computer, summary| {
            let run = Id::new();
            insert_run(&mut state, run, chat_id, bot, acting, approval_id);
            approvals.push(approval(
                approval_id,
                run,
                bot,
                computer,
                chat_id,
                acting,
                summary,
            ));
        };
        add(
            approval_chat_member,
            chat_member,
            member.id,
            local,
            STORED_SUMMARY,
        );
        add(
            approval_hosted_member,
            chat_member,
            member.id,
            hosted,
            STORED_SUMMARY,
        );
        add(
            approval_chat_owner,
            chat_owner,
            owner.id,
            local,
            STORED_SUMMARY,
        );
        add(approval_group, group, member.id, local, STORED_SUMMARY);
        add(approval_board, board, member.id, local, STORED_SUMMARY);

        // The Local Computer is deleted while the cards wait: the historical
        // Computer is unknown, so only the Bot's owner may see its path.
        state.computers.remove(&local);
        approvals
    };
    for view in &mut seeded_approvals {
        if view.approval == approval_chat_owner {
            view.script = Some("mail.sh".to_owned());
        }
    }
    let url = format!("sqlite://{}", space.home.db_path().display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    for view in &seeded_approvals {
        sqlx::query(
            "INSERT INTO approvals (
                approval_id, run_id, chat_id, bot_id, action_id, tool, summary,
                reason, decided, expired, expires_at, seq, handoff, card_json
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, 0, NULL, ?, 0, ?)",
        )
        .bind(view.approval.to_string())
        .bind(view.run.to_string())
        .bind(view.chat.to_string())
        .bind(view.bot.to_string())
        .bind(view.action.to_string())
        .bind(&view.tool)
        .bind(&view.summary)
        .bind("rule")
        .bind(view.seq.as_i64())
        .bind(serde_json::to_string(view).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    Fixture {
        space,
        owner,
        member,
        chat_member,
        chat_owner,
        group,
        board,
        approval_chat_member,
        approval_hosted_member,
        approval_chat_owner,
        approval_group,
        approval_board,
    }
}

impl Fixture {
    async fn list(&self, caller: &Account, chat: Option<Id>) -> Vec<Value> {
        let outcome = execute(
            &self.space.context(),
            caller,
            &session(),
            Id::new(),
            CommandCall::ApprovalList { chat },
        )
        .await
        .expect("the Approval list succeeds");
        outcome
            .result
            .as_array()
            .cloned()
            .expect("an Approval list")
    }

    fn card(cards: &[Value], approval: Id) -> &Value {
        cards
            .iter()
            .find(|card| card["approval"] == json!(approval))
            .expect("the card is listed")
    }
}

fn assert_hidden(card: &Value, context: &str) {
    assert_eq!(card["summary"], json!(HIDDEN_SUMMARY), "{context}: {card}");
    assert!(
        card.get("cwd").is_none_or(Value::is_null),
        "{context}: the hidden directory is absent from cwd: {card}"
    );
    for field in [
        "lasting_scope",
        "lasting_scope_display",
        "grant_folder",
        "read_grant_folder",
    ] {
        assert!(
            card.get(field).is_none_or(Value::is_null),
            "{context}: the hidden directory is absent from {field}: {card}"
        );
    }
    assert!(
        !card.to_string().contains(PRIVATE),
        "{context}: no field carries the private path: {card}"
    );
}

fn assert_visible(card: &Value, context: &str) {
    assert_eq!(card["summary"], json!(STORED_SUMMARY), "{context}: {card}");
    assert_eq!(card["cwd"], json!(PRIVATE), "{context}: {card}");
    assert_eq!(
        card["lasting_scope"],
        json!({"files": {"path": PRIVATE}}),
        "{context}: {card}"
    );
    assert_eq!(card["grant_folder"], json!(PRIVATE), "{context}: {card}");
}

#[tokio::test]
async fn approval_list_full_cards_hide_a_deleted_local_directory() {
    let fixture = fixture().await;

    // Chat full cards: the non-owner read hides the deleted Local directory;
    // the known Hosted Computer and the Bot owner keep theirs.
    let cards = fixture
        .list(&fixture.member, Some(fixture.chat_member))
        .await;
    assert_hidden(
        Fixture::card(&cards, fixture.approval_chat_member),
        "member Chat card",
    );
    assert_visible(
        Fixture::card(&cards, fixture.approval_hosted_member),
        "member Hosted card",
    );
    let cards = fixture.list(&fixture.owner, Some(fixture.chat_owner)).await;
    assert_visible(
        Fixture::card(&cards, fixture.approval_chat_owner),
        "owner Chat card",
    );

    // Group and Board cards go through `approval_cards_in`, which returns
    // the full card for the answerable Acting User.
    let cards = fixture.list(&fixture.member, Some(fixture.group)).await;
    assert_hidden(
        Fixture::card(&cards, fixture.approval_group),
        "member Group card",
    );
    let cards = fixture.list(&fixture.member, Some(fixture.board)).await;
    assert_hidden(
        Fixture::card(&cards, fixture.approval_board),
        "member Board card",
    );
}

#[tokio::test]
async fn approval_list_full_cards_keep_the_skill_script_name() {
    let fixture = fixture().await;

    let cards = fixture.list(&fixture.owner, Some(fixture.chat_owner)).await;
    let card = Fixture::card(&cards, fixture.approval_chat_owner);
    assert_eq!(
        card["script"],
        json!("mail.sh"),
        "a reloaded skill card keeps its script name"
    );
}

#[tokio::test]
async fn attention_list_full_cards_hide_a_deleted_local_directory() {
    let fixture = fixture().await;

    let outcome = execute(
        &fixture.space.context(),
        &fixture.member,
        &session(),
        Id::new(),
        CommandCall::AttentionList,
    )
    .await
    .expect("attention_list succeeds");
    let items = outcome.result["items"].as_array().expect("attention items");
    for approval in [
        fixture.approval_chat_member,
        fixture.approval_group,
        fixture.approval_board,
    ] {
        let item = items
            .iter()
            .find(|item| item["id"] == json!(approval))
            .expect("the member sees the card");
        assert_eq!(item["summary"], json!(HIDDEN_SUMMARY));
        assert_hidden(&item["approval"], "member attention card");
    }
    let hosted = items
        .iter()
        .find(|item| item["id"] == json!(fixture.approval_hosted_member))
        .expect("the member sees the Hosted card");
    assert_visible(&hosted["approval"], "member Hosted attention card");

    let outcome = execute(
        &fixture.space.context(),
        &fixture.owner,
        &session(),
        Id::new(),
        CommandCall::AttentionList,
    )
    .await
    .expect("attention_list succeeds");
    let item = outcome.result["items"]
        .as_array()
        .expect("attention items")
        .iter()
        .find(|item| item["id"] == json!(fixture.approval_chat_owner))
        .expect("the owner sees the card");
    assert_eq!(item["summary"], json!(STORED_SUMMARY));
    assert_visible(&item["approval"], "owner attention card");
}
