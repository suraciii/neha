//! Owned StateDelta coalescing, sequence propagation, and direct-reducer A/B checks.

use std::collections::{HashMap, HashSet};

use neha::record::{Author, EventKind, RunStatus};
use neha::seq::Seq;
use sha2::{Digest, Sha256};

use super::overlay::{apply_both_cold_ok, apply_both_ok};
use super::*;
use crate::commit::CommitPlan;
use crate::state::history::{HistoryChange, HistoryCollection, HistoryError};
use crate::state::overlay::{Change, GroupChange, probes};
use crate::state::{FileView, StateAccess, StateCollections, WakeupState};

fn seq(value: i64) -> Seq {
    Seq::from_i64(value).unwrap()
}

fn history_file(id: Id, chat: Id, value: i64) -> FileView {
    FileView {
        id,
        chat,
        name: format!("file-{value}.csv"),
        media_type: "text/csv".to_owned(),
        size: value as u64,
        sha256: "a".repeat(64),
        author: Author::User(Id::new()),
        acting: None,
        at: Timestamp::UNIX_EPOCH,
        seq: seq(value),
    }
}

fn canonical_checksum(state: &State) -> [u8; 32] {
    let value = serde_json::to_value(state).unwrap();
    Sha256::digest(serde_json::to_vec(&value).unwrap()).into()
}

fn mcp_added(server: Id, name: &str, seq: i64) -> Event {
    let by = Id::new();
    event(
        EventKind::McpServerAdded,
        Author::User(by),
        serde_json::json!({
            "server": server,
            "name": name,
            "url": "https://example.com/mcp",
            "scope": "space",
            "by": by,
        }),
        seq,
    )
}

fn mcp_removed(server: Id, seq: i64) -> Event {
    event(
        EventKind::McpServerRemoved,
        Author::User(Id::new()),
        serde_json::json!({"server": server}),
        seq,
    )
}

#[test]
fn map_delta_coalesces_create_delete_and_delete_recreate_with_last_touch_seq() {
    let (base, owner, _bot, _chat) = vault_state();

    let absent = Id::new();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(4));
    let mut created = base.users[&owner].clone();
    created.id = absent;
    overlay.insert_user(absent, created);
    overlay.remove_user(&absent);
    overlay.commit_event();
    let delta = overlay.into_delta();
    assert!(delta.users.changes.is_empty());
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &base);

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(4));
    overlay.remove_user(&owner);
    overlay.commit_event();
    overlay.begin_event(seq(5));
    let mut recreated = base.users[&owner].clone();
    recreated.display_name = "Recreated".to_owned();
    overlay.insert_user(owner, recreated.clone());
    overlay.commit_event();
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert_eq!(delta.users.changes.len(), 1);
    let (id, change) = &delta.users.changes[0];
    assert_eq!(*id, owner);
    let Change::Upsert(touch) = change else {
        panic!("delete/recreate must coalesce to one upsert");
    };
    assert_eq!(touch.seq, seq(5));
    assert_eq!(touch.value, recreated);
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);
}

#[test]
fn set_order_and_scalar_deltas_coalesce_and_keep_the_last_touch_seq() {
    let mut base = State::default();
    let user = Id::new();
    base.user_order.push(user);
    base.handoff_runs.insert(user);

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(4));
    overlay.remove_handoff_run(&user);
    overlay.commit_event();
    overlay.begin_event(seq(5));
    overlay.insert_handoff_run(user);
    overlay.commit_event();
    overlay.begin_event(seq(6));
    overlay.retain_user_order(|_| false);
    overlay.commit_event();
    overlay.begin_event(seq(7));
    overlay.push_user_order(user);
    overlay.commit_event();
    overlay.begin_event(seq(8));
    overlay.push_user_order(user);
    overlay.commit_event();
    overlay.begin_event(seq(9));
    overlay.set_standing_work_paused(true);
    overlay.commit_event();
    overlay.begin_event(seq(10));
    overlay.set_standing_work_paused(false);
    overlay.commit_event();

    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert_eq!(delta.handoff_runs.changes, vec![(user, true, seq(5))]);
    assert_eq!(delta.user_order.removed, vec![(0, user)]);
    assert_eq!(delta.user_order.appended, vec![user, user]);
    assert_eq!(delta.user_order.seq, Some(seq(8)));
    let paused = delta.standing_work_paused.value.as_ref().unwrap();
    assert!(!paused.value);
    assert_eq!(paused.seq, seq(10));
    assert_eq!(expected.user_order, vec![user, user]);
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);

    let absent = Id::new();
    let empty = State::default();
    let mut overlay = OverlayState::new(&empty, ReadSet::all());
    overlay.begin_event(seq(4));
    overlay.insert_handoff_run(absent);
    overlay.commit_event();
    overlay.begin_event(seq(5));
    overlay.remove_handoff_run(&absent);
    overlay.commit_event();
    assert!(overlay.into_delta().handoff_runs.changes.is_empty());
}

#[test]
fn duplicate_order_appends_and_retains_match_direct_vec_semantics() {
    let owner = Id::new();
    let computer = Id::new();
    let create = |seq| {
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            seq,
        )
    };
    let base = State::default();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    for event in [create(1), create(2)] {
        apply_both_ok(&mut direct, &mut overlay, &event);
    }
    assert_eq!(direct.computer_order, vec![computer, computer]);
    let delta = overlay.clone().into_delta();
    assert_eq!(delta.computer_order.appended, vec![computer, computer]);
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &direct);

    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": computer}),
            3,
        ),
    );
    assert!(direct.computer_order.is_empty());
    let delta = overlay.into_delta();
    assert!(delta.computer_order.appended.is_empty());
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &direct);
}

#[test]
fn vec_recreate_moves_to_the_end_as_one_append_and_repeated_moves_coalesce() {
    let first = Id::new();
    let second = Id::new();
    let mut base = State::default();
    base.apply(&mcp_added(first, "first", 1)).unwrap();
    base.apply(&mcp_added(second, "second", 2)).unwrap();
    let events = [
        mcp_removed(first, 3),
        mcp_added(first, "first-again", 4),
        mcp_removed(first, 5),
        mcp_added(first, "first-final", 6),
    ];
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    for event in &events {
        direct.apply(event).unwrap();
        apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            event,
        )
        .unwrap();
    }
    let expected = overlay.materialize();
    assert_state_eq_ignoring_ephemeral(&expected, &direct);
    assert_eq!(
        direct
            .mcps
            .iter()
            .map(|view| view.server)
            .collect::<Vec<_>>(),
        vec![second, first]
    );

    let delta = overlay.into_delta();
    assert!(delta.mcps.base.is_empty());
    assert_eq!(delta.mcps.appended.len(), 1);
    let append = &delta.mcps.appended[0];
    assert_eq!(append.replaces_base, Some(0));
    assert_eq!(append.touch.seq, seq(6));
    assert_eq!(append.touch.value.name, "first-final");
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &direct);
}

#[test]
fn vec_removal_keeps_base_index_and_append_order() {
    let first = Id::new();
    let middle = Id::new();
    let last = Id::new();
    let appended = Id::new();
    let mut base = State::default();
    base.apply(&mcp_added(first, "first", 1)).unwrap();
    base.apply(&mcp_added(middle, "middle", 2)).unwrap();
    base.apply(&mcp_added(last, "last", 3)).unwrap();
    let events = [mcp_removed(middle, 4), mcp_added(appended, "appended", 5)];
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    for event in &events {
        direct.apply(event).unwrap();
        apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            event,
        )
        .unwrap();
    }
    let delta = overlay.into_delta();
    assert_eq!(delta.mcps.base.len(), 1);
    assert_eq!(delta.mcps.base[0].id, middle);
    assert_eq!(delta.mcps.base[0].index, 1);
    assert!(
        matches!(delta.mcps.base[0].change, Change::Delete { seq: deleted } if deleted == seq(4))
    );
    assert_eq!(delta.mcps.appended[0].replaces_base, None);
    assert_eq!(delta.mcps.appended[0].touch.seq, seq(5));
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &direct);
    assert_eq!(
        direct
            .mcps
            .iter()
            .map(|view| view.server)
            .collect::<Vec<_>>(),
        vec![first, last, appended]
    );
}

#[test]
fn duplicate_ids_in_the_final_vec_delta_are_preserved_and_diagnosed() {
    let server = Id::new();
    let empty = State::default();
    let mut direct = empty.clone();
    let mut overlay = OverlayState::new(&empty, ReadSet::all());
    for event in [
        mcp_added(server, "first", 4),
        mcp_added(server, "second", 5),
    ] {
        direct.apply(&event).unwrap();
        apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event,
        )
        .unwrap();
    }
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert_eq!(delta.mcps.appended.len(), 2);
    assert_eq!(delta.duplicate_ids(), vec![("mcps", server)]);
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&empty), &direct);
    assert_state_eq_ignoring_ephemeral(&expected, &direct);
}

#[test]
fn btree_vec_replacement_and_nested_threads_keep_their_last_touch_seq() {
    let owner = Id::new();
    let group = Id::new();
    let root = Id::new();
    let board = Id::new();
    let server = Id::new();
    let mut base = State::default();
    a_user(&mut base, owner, 0);
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        1,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": root, "chat": group, "text": "root"}),
        2,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::BoardCreated,
        Author::User(owner),
        serde_json::json!({
            "board": board,
            "owner": owner,
            "name": "Board",
            "claimants": [],
            "tags": [],
        }),
        3,
    ))
    .unwrap();
    base.apply(&mcp_added(server, "server", 4)).unwrap();
    let by = base.mcps[0].by;
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    for event in [
        event(
            EventKind::McpServerUpdated,
            Author::User(by),
            serde_json::json!({
                "server": server,
                "url": "https://updated.example/mcp",
                "credential": false,
                "by": by,
            }),
            5,
        ),
        event(
            EventKind::BoardUpdated,
            Author::User(owner),
            serde_json::json!({"board": board, "name": "Updated"}),
            6,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": group, "text": "one", "reply_to": root}),
            7,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": group, "text": "two", "reply_to": root}),
            8,
        ),
    ] {
        apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event,
        )
        .unwrap();
    }
    let delta = overlay.into_delta();
    assert_eq!(delta.mcps.base.len(), 1);
    let Change::Upsert(server) = &delta.mcps.base[0].change else {
        panic!("MCP update must be an upsert");
    };
    assert_eq!(server.seq, seq(5));
    assert_eq!(delta.boards.changes.len(), 1);
    let Change::Upsert(board) = &delta.boards.changes[0].1 else {
        panic!("Board update must be an upsert");
    };
    assert_eq!(board.seq, seq(6));
    assert_eq!(delta.group_threads.threads.len(), 1);
    let Change::Upsert(thread) = &delta.group_threads.threads[0].1 else {
        panic!("Group Thread update must be an upsert");
    };
    assert_eq!(thread.seq, seq(8));
}

#[test]
fn board_grants_and_archival_replay_identically_through_the_overlay() {
    use serde_json::json;

    let mut base = State::default();
    let (owner, manager, board) = (Id::new(), Id::new(), Id::new());
    a_user(&mut base, owner, 1);
    a_user(&mut base, manager, 2);
    let bot = a_bot(&mut base, owner, 3);
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    let user = json!({"kind": "user", "id": manager});
    let robot = json!({"kind": "bot", "id": bot});
    let everyone = json!({"kind": "everyone"});
    let mut seq = 4;
    let mut apply = |state: &mut State, kind, actor, data| {
        seq += 1;
        apply_both_ok(
            state,
            &mut overlay,
            &event(kind, Author::User(actor), data, seq),
        );
    };
    apply(
        &mut direct,
        EventKind::BoardCreated,
        owner,
        json!({
            "board": board, "owner": owner, "name": "Team", "standalone": true,
            "claimants": [], "tags": [],
        }),
    );
    for (principal, role) in [
        (&user, "read"),
        (&user, "manage"),
        (&robot, "post"),
        (&everyone, "read"),
    ] {
        apply(
            &mut direct,
            EventKind::BoardGrantSet,
            owner,
            json!({"board": board, "principal": principal, "role": role}),
        );
    }
    assert_eq!(
        direct.container_role(board, manager),
        Some(GroupRole::Manage)
    );
    assert_eq!(
        direct.container_role(board, Id::new()),
        Some(GroupRole::Read)
    );
    assert_eq!(direct.bot_container_role(board, bot), Some(GroupRole::Post));
    assert!(
        direct.boards[&board]
            .members
            .iter()
            .all(|grant| grant.subscription.is_none())
    );
    assert!(direct.can_act_in_conversation(board, bot, manager));
    apply(
        &mut direct,
        EventKind::BoardCanvasSaved,
        manager,
        json!({"board": board, "revision": 1, "content": "Plan"}),
    );
    assert_eq!(
        direct.boards[&board].canvas.as_ref().unwrap().updated_by,
        Author::User(manager)
    );
    for archived in [true, false] {
        apply(
            &mut direct,
            EventKind::BoardArchived,
            manager,
            json!({"board": board, "archived": archived}),
        );
        assert_eq!(
            direct.can_act_in_conversation(board, bot, manager),
            !archived
        );
        assert!(direct.reads_container(board, manager));
    }
    for principal in [robot, everyone, user] {
        apply(
            &mut direct,
            EventKind::BoardGrantRevoked,
            manager,
            json!({"board": board, "principal": principal}),
        );
    }
    assert_eq!(direct.bot_container_role(board, bot), None);
    assert_eq!(direct.container_role(board, manager), None);
    assert_eq!(direct.container_role(board, owner), Some(GroupRole::Manage));
}

#[test]
fn board_deletion_checks_the_user_snapshot_and_removes_only_the_boards_history() {
    use neha::record::NotificationScope;
    use serde_json::json;

    let mut base = State::default();
    let (board, group, root) = (Id::new(), Id::new(), Id::new());
    let mut readers = [Id::new(), Id::new()];
    readers.sort_unstable();
    let [reader, owner] = readers;
    a_user(&mut base, owner, 1);
    a_user(&mut base, reader, 2);
    let bot = a_bot(&mut base, owner, 3);
    let author = Author::User(owner);
    for change in [
        event(
            EventKind::BoardCreated,
            author,
            json!({
                "board": board, "owner": owner, "name": "Launch", "standalone": true,
                "claimants": [], "tags": [],
            }),
            5,
        ),
        event(
            EventKind::BoardGrantSet,
            author,
            json!({
                "board": board, "principal": {"kind": "user", "id": reader}, "role": "manage",
            }),
            6,
        ),
        event(
            EventKind::BoardGrantSet,
            author,
            json!({
                "board": board, "principal": {"kind": "bot", "id": bot}, "role": "post",
            }),
            7,
        ),
        event(
            EventKind::GroupCreated,
            author,
            json!({"group": group, "owner": owner, "name": "Team"}),
            8,
        ),
    ] {
        base.apply(&change).unwrap();
    }
    base.groups.get_mut(&group).unwrap().board_id = Some(board);
    let scope = NotificationScope::Board { board };
    base.insert_notification_mute((owner, scope), true);
    base.insert_notification_mute((owner, NotificationScope::Space), true);
    base.messages.push(
        serde_json::from_value(json!({
            "id": root, "chat": board, "author": author, "text": "Launch", "thread_id": root,
            "seq": seq(9), "at": Timestamp::UNIX_EPOCH,
        }))
        .unwrap(),
    );
    base.files.push(history_file(Id::new(), board, 10));
    base.files.push(history_file(Id::new(), group, 11));
    assert!(base.group_threads.contains_key(&board));
    let delete = |actor, members: Vec<Id>, public| {
        event(
            EventKind::BoardDeleted,
            Author::User(actor),
            json!({"board": board, "owner": owner, "members": members, "was_public": public}),
            12,
        )
    };
    for invalid in [
        delete(reader, readers.to_vec(), false),
        delete(owner, vec![reader], false),
        delete(owner, vec![owner, reader], false),
        delete(owner, vec![reader, owner, bot], false),
        delete(owner, readers.to_vec(), true),
    ] {
        assert!(base.apply(&invalid).is_err());
    }
    let deleted = delete(owner, readers.to_vec(), false);
    let run = Id::new();
    for status in [RunStatus::Running, RunStatus::Waiting] {
        base.chat_runs_entry(board).follow(run, seq(11), status);
        assert!(base.apply(&deleted).is_err());
    }
    base.chat_runs_entry(board)
        .follow(run, seq(11), RunStatus::Succeeded);
    assert!(base.boards.contains_key(&board));
    assert!(!base.messages.is_empty());
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(&mut direct, &mut overlay, &deleted);
    assert!(!direct.boards.contains_key(&board));
    assert!(!direct.group_threads.contains_key(&board));
    assert!(direct.chat_runs_index(&board).is_none());
    assert!(direct.messages.is_empty());
    assert_eq!(
        direct
            .files
            .iter()
            .map(|file| file.chat)
            .collect::<Vec<_>>(),
        [group]
    );
    assert_eq!(direct.groups[&group].board_id, None);
    assert!(!direct.notification_mutes.contains_key(&(owner, scope)));
    assert!(direct.muted(owner, NotificationScope::Space));
}

#[test]
fn replaying_an_unknown_board_deletion_still_detaches_stale_groups() {
    let (board, owner, group) = (Id::new(), Id::new(), Id::new());
    let mut base = State::default();
    a_user(&mut base, owner, 1);
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        2,
    ))
    .unwrap();
    base.groups.get_mut(&group).unwrap().board_id = Some(board);
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::BoardDeleted,
            Author::User(owner),
            serde_json::json!({"board": board}),
            3,
        ),
    );
    assert_eq!(direct.groups[&group].board_id, None);
}

#[test]
fn nested_group_threads_expire_with_the_group_and_create_delete_has_no_delta() {
    let owner = Id::new();
    let group = Id::new();
    let root = Id::new();
    let reply = Id::new();
    let mut base = State::default();
    a_user(&mut base, owner, 0);
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        1,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": root, "chat": group, "text": "root"}),
        2,
    ))
    .unwrap();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    for event in [
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": reply, "chat": group, "text": "reply", "reply_to": root}),
            3,
        ),
        event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
            4,
        ),
    ] {
        direct.apply(&event).unwrap();
        apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event,
        )
        .unwrap();
    }
    let delta = overlay.into_delta();
    assert!(delta.group_threads.threads.is_empty());
    assert_eq!(delta.group_threads.groups.len(), 1);
    assert!(matches!(
        delta.group_threads.groups[0].1,
        GroupChange::Delete { seq: deleted } if deleted == seq(4)
    ));
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &direct);
    assert!(direct.messages.iter().any(|message| message.id == root));

    let mut empty = State::default();
    a_user(&mut empty, owner, 0);
    let mut overlay = OverlayState::new(&empty, ReadSet::all());
    for event in [
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Temporary"}),
            1,
        ),
        event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
            2,
        ),
    ] {
        apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event,
        )
        .unwrap();
    }
    let delta = overlay.into_delta();
    assert!(delta.group_threads.groups.is_empty());
    assert!(delta.group_threads.threads.is_empty());
}

#[test]
fn a_seeded_two_hundred_event_batch_materializes_to_the_direct_state() {
    let (base, owner, bot, chat) = vault_state();
    let mut generator = base.clone();
    let mut events = Vec::new();
    let mut seed = 0x5eed_u64;
    let mut latest_work = None;
    for (index, seq) in (0..200).zip(4_i64..) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let event = match index % 10 {
            0 => {
                let run = Id::new();
                acted_event(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            1 => {
                let run = generator
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Queued)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            2 => {
                let run = generator
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Running)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    owner,
                    run_finished(run, "succeeded"),
                    seq,
                )
            }
            3 => event(
                EventKind::NotificationMuted,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "scope": {"kind": "space"},
                    "muted": seed & 1 == 0,
                }),
                seq,
            ),
            4 => event(
                EventKind::UserInFlightMode,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "in_flight_mode": if seed & 1 == 0 { "steer" } else { "queue" },
                }),
                seq,
            ),
            5 => event(
                EventKind::UserPrimaryBotSet,
                Author::User(owner),
                serde_json::json!({"user": owner, "bot": bot}),
                seq,
            ),
            6 => event(
                EventKind::SpaceUpdated,
                Author::User(owner),
                serde_json::json!({
                    "welcome_bot": seed & 1 == 0,
                    "standing_work_paused": seed & 2 == 0,
                }),
                seq,
            ),
            7 => event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("message {index} {}", seed % 997),
                }),
                seq,
            ),
            8 => {
                let work = Id::new();
                latest_work = Some(work);
                acted_event(
                    EventKind::StandingWorkAdded,
                    Author::Bot(bot),
                    owner,
                    serde_json::json!({
                        "work": work,
                        "bot": bot,
                        "conversation": chat,
                        "creator": owner,
                        "name": format!("work-{index}"),
                        "trigger": {"kind": "schedule", "every_seconds": 300},
                        "prompt": "do it",
                        "time_zone": "UTC",
                    }),
                    seq,
                )
            }
            _ => acted_event(
                EventKind::StandingWorkUpdated,
                Author::Bot(bot),
                owner,
                serde_json::json!({"work": latest_work.unwrap(), "name": format!("updated-{index}")}),
                seq,
            ),
        };
        generator.apply(&event).unwrap();
        events.push(event);
    }

    let mut direct = base.clone();
    for event in &events {
        direct.apply(event).unwrap();
    }
    assert_state_eq_ignoring_ephemeral(&direct, &generator);
    let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
    let plan = CommitPlan::build(&base, seq(3), events, &wakeup, Timestamp::UNIX_EPOCH).unwrap();
    assert_state_eq_ignoring_ephemeral(&plan.state_delta().materialize(&base), &direct);
    let mut applied = base.clone();
    plan.state_delta().apply_to(&mut applied);
    assert_state_eq_ignoring_ephemeral(&applied, &direct);
}

#[test]
fn apply_to_matches_materialization_for_order_set_btree_and_group_threads() {
    let old = Id::new();
    let new = Id::new();
    let group = Id::new();
    let old_thread = Id::new();
    let new_thread = Id::new();
    let old_task = Id::new();
    let new_task = Id::new();
    let task = |id| crate::state::TaskView {
        task: id,
        group,
        root_message: Id::new(),
        thread: Id::new(),
        owner: Id::new(),
        assignee: None,
        tags: Vec::new(),
        needs: Vec::new(),
        state: neha::record::TaskState::Ready,
        active_run: None,
        claimed_by: None,
        created: Timestamp::UNIX_EPOCH,
        changed_seq: seq(1),
    };
    let thread = |id| crate::state::ThreadView {
        id,
        chat: group,
        author: Author::User(Id::new()),
        preview: "preview".to_owned(),
        card: None,
        file: None,
        created: Timestamp::UNIX_EPOCH,
        created_seq: seq(1),
        reply_count: 0,
        latest: None,
        participants: Vec::new(),
        last_activity: Timestamp::UNIX_EPOCH,
        last_activity_seq: seq(1),
    };
    let mut base = State::default();
    base.user_order.push(old);
    base.handoff_runs.insert(old);
    base.tasks.insert(old_task, task(old_task));
    base.group_threads
        .insert(group, HashMap::from([(old_thread, thread(old_thread))]));

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(4));
    overlay.retain_user_order(|id| *id != old);
    overlay.push_user_order(new);
    overlay.remove_handoff_run(&old);
    overlay.insert_handoff_run(new);
    overlay
        .task_mut(&old_task)
        .unwrap()
        .tags
        .push("updated".to_owned());
    overlay.insert_task(new_task, task(new_task));
    overlay.remove_group_threads(group);
    overlay.create_group_threads(group);
    overlay.insert_group_thread(group, new_thread, thread(new_thread));
    overlay.commit_event();

    let delta = overlay.into_delta();
    let mut applied = base.clone();
    delta.apply_to(&mut applied);
    assert_state_eq_ignoring_ephemeral(&applied, &delta.materialize(&base));
    assert_eq!(applied.user_order, vec![new]);
    assert_eq!(applied.handoff_runs, HashSet::from([new]));
    assert!(applied.tasks.contains_key(&new_task));
    assert_eq!(applied.tasks[&old_task].tags, vec!["updated"]);
    assert_eq!(
        applied
            .group_threads
            .get(&group)
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![new_thread]
    );
}

#[test]
fn remaining_event_kinds_have_representative_successful_delta_paths() {
    let (mut direct, owner, bot, chat) = vault_state();
    let member = Id::new();
    a_user(&mut direct, member, 4);
    let other_computer = Id::new();
    direct
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": other_computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/other",
            }),
            5,
        ))
        .unwrap();
    let group = Id::new();
    direct
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            6,
        ))
        .unwrap();
    for (seq, member) in [(7, member), (8, bot)] {
        direct
            .apply(&event(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "member": if member == bot {
                        serde_json::json!({"kind": "bot", "id": bot})
                    } else {
                        serde_json::json!({"kind": "user", "id": member})
                    },
                    "added_by": owner,
                }),
                seq,
            ))
            .unwrap();
    }
    let root = Id::new();
    direct
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": root, "chat": group, "text": "root"}),
            9,
        ))
        .unwrap();
    let board = Id::new();
    direct
        .apply(&event(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Board",
                "claimants": [],
                "tags": [],
            }),
            10,
        ))
        .unwrap();
    let task = Id::new();
    direct
        .apply(&event(
            EventKind::TaskCreated,
            Author::User(owner),
            serde_json::json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "tags": [],
                "needs": [],
                "state": "ready",
            }),
            11,
        ))
        .unwrap();
    let page = Id::new();
    direct
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Report",
            }),
            12,
        ))
        .unwrap();
    direct
        .apply(&acted_event(
            EventKind::PageSaved,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "version": 1,
                "media_type": "text/html",
                "size": 5,
                "sha256": "a".repeat(64),
            }),
            13,
        ))
        .unwrap();
    let transferred_page = Id::new();
    let archived_page = Id::new();
    for (seq, page) in [(14, transferred_page), (15, archived_page)] {
        direct
            .apply(&acted_event(
                EventKind::PageCreated,
                Author::Bot(bot),
                member,
                serde_json::json!({
                    "page": page,
                    "owner": member,
                    "bot": bot,
                    "source_chat": group,
                    "title": "Member report",
                }),
                seq,
            ))
            .unwrap();
        direct.pages.get_mut(&page).unwrap().view.access =
            PageAccess::People { users: vec![owner] };
    }
    let run = Id::new();
    direct
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            16,
        ))
        .unwrap();
    let base = ReplayState::from_snapshot(direct, ColdSnapshot::new(Seq::from_i64(16).unwrap()));
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot(), ReadSet::all());
    let mut cold = ColdStore::complete();
    let mut next_seq = 17;
    let computer = base.bots[&bot].computer;
    let mut push = |kind, author, data| {
        let event = if matches!(author, Author::Bot(_))
            || matches!(
                kind,
                EventKind::VaultDeclined | EventKind::VaultSaved | EventKind::VaultRequestGranted
            ) {
            acted_event(kind, author, owner, data, next_seq)
        } else {
            event(kind, author, data, next_seq)
        };
        next_seq += 1;
        apply_both_cold_ok(&mut direct, &mut overlay, &mut cold, &event);
    };

    push(
        EventKind::RunContext,
        Author::Bot(bot),
        serde_json::json!({"run": run, "working_dir": "/tmp", "writable": true}),
    );
    push(
        EventKind::RunStarted,
        Author::Bot(bot),
        run_data(chat, bot, run),
    );
    push(
        EventKind::RunAccess,
        Author::Bot(bot),
        serde_json::json!({"run": run, "full_access": false, "grants": [], "cwd_writable": true}),
    );
    let steer = Id::new();
    push(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": steer, "chat": chat, "text": "steer"}),
    );
    push(
        EventKind::RunSteered,
        Author::User(owner),
        serde_json::json!({"run": run, "message": steer}),
    );
    push(
        EventKind::RunReply,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "content": null,
            "consumed_steers": [steer],
            "calls": [{"call": "plan-call", "tool": "plan", "arguments": {"entries": []}}],
        }),
    );
    push(
        EventKind::SubagentAnswered,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "call": "subagent-call",
            "answer": "queued",
        }),
    );
    let action = Id::new();
    push(
        EventKind::ActionStarted,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": "shell",
            "arguments": {"command": "true"},
        }),
    );
    push(
        EventKind::ActionFinished,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": "shell",
            "status": "succeeded",
            "output": "ok",
        }),
    );
    push(
        EventKind::RunPlanned,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "plan-call", "entries": []}),
    );
    push(
        EventKind::RunWaiting,
        Author::Bot(bot),
        serde_json::json!({"run": run, "reason": "control"}),
    );
    push(
        EventKind::RunResumed,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "reason": "control",
            "instruction": AFTER_CONTROL_NOTE,
        }),
    );
    let approval = Id::new();
    push(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        approval_requested(chat, bot, computer, owner, run, approval),
    );
    push(
        EventKind::ApprovalExpired,
        Author::Bot(bot),
        serde_json::json!({"approval": approval, "run": run}),
    );
    let answered_request = Id::new();
    push(
        EventKind::VaultRequested,
        Author::Bot(bot),
        vault_requested(answered_request, run, chat, bot, owner, "answered", None),
    );
    push(
        EventKind::VaultSaved,
        Author::User(owner),
        vault_saved(
            answered_request,
            owner,
            "answered",
            VaultBots::All,
            Some(answered_request),
            None,
        ),
    );
    push(
        EventKind::VaultAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "call-1", "answer": "saved"}),
    );
    let expired_request = Id::new();
    push(
        EventKind::VaultRequested,
        Author::Bot(bot),
        vault_requested(expired_request, run, chat, bot, owner, "expired", None),
    );
    push(
        EventKind::CredentialExpired,
        Author::Bot(bot),
        serde_json::json!({"request": expired_request, "run": run}),
    );
    let question = Id::new();
    push(
        EventKind::MessageAdded,
        Author::Bot(bot),
        serde_json::json!({
            "message": question,
            "chat": chat,
            "text": "Continue?",
            "run": run,
            "card": {"kind": "question", "question": question, "input": {"text": "Continue?"}},
        }),
    );
    push(
        EventKind::QuestionRequested,
        Author::Bot(bot),
        serde_json::json!({
            "question": question,
            "message": question,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "question-call",
            "input": {"text": "Continue?"},
        }),
    );
    push(
        EventKind::QuestionExpired,
        Author::Bot(bot),
        serde_json::json!({"question": question, "run": run}),
    );
    let declined_request = Id::new();
    push(
        EventKind::VaultRequested,
        Author::Bot(bot),
        vault_requested(declined_request, run, chat, bot, owner, "declined", None),
    );
    push(
        EventKind::VaultDeclined,
        Author::User(owner),
        serde_json::json!({"request": declined_request, "run": run, "user": owner}),
    );
    // A request answered by an entry the User already holds: the grant admits
    // the entry to the run without saving a new one.
    let shared = Id::new();
    push(
        EventKind::VaultSaved,
        Author::User(owner),
        vault_saved(shared, owner, "shared-key", VaultBots::All, None, None),
    );
    let granted_request = Id::new();
    push(
        EventKind::VaultRequested,
        Author::Bot(bot),
        vault_requested(granted_request, run, chat, bot, owner, "granted", None),
    );
    push(
        EventKind::VaultRequestGranted,
        Author::User(owner),
        serde_json::json!({
            "request": granted_request,
            "run": run,
            "entry": shared,
            "bot": bot,
            "persistent": false,
        }),
    );
    push(
        EventKind::ChatCompacted,
        Author::Bot(bot),
        compaction(chat, bot, 20, "steer"),
    );
    let work = Id::new();
    push(
        EventKind::StandingWorkAdded,
        Author::Bot(bot),
        serde_json::json!({
            "work": work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "daily",
            "trigger": {"kind": "schedule", "every_seconds": 300},
            "prompt": "do it",
            "time_zone": "UTC",
        }),
    );
    push(
        EventKind::StandingWorkStopped,
        Author::Bot(bot),
        serde_json::json!({
            "work": work,
            "bot": bot,
            "creator": owner,
            "conversation": chat,
        }),
    );
    push(
        EventKind::UserUpdated,
        Author::User(owner),
        serde_json::json!({"user": member, "role": "admin"}),
    );
    push(
        EventKind::SpaceQuotasUpdated,
        Author::User(owner),
        serde_json::json!({"desktops_per_user": 1, "desktops_per_space": 2}),
    );
    push(
        EventKind::SpaceReviewModel,
        Author::User(owner),
        serde_json::json!({"model": Id::new()}),
    );
    push(
        EventKind::InvitationChanged,
        Author::User(owner),
        serde_json::json!({}),
    );
    push(
        EventKind::BotMoved,
        Author::User(owner),
        serde_json::json!({"bot": bot, "from": computer, "to": other_computer}),
    );
    push(
        EventKind::GroupBotSubscriptionSet,
        Author::User(owner),
        serde_json::json!({"group": group, "bot": bot, "subscription": "mentions"}),
    );
    push(
        EventKind::GroupUpdated,
        Author::User(owner),
        serde_json::json!({
            "group": group,
            "name": "Research",
            "description": "Long-running source gathering.",
        }),
    );
    push(
        EventKind::GroupMemberRemoved,
        Author::User(owner),
        serde_json::json!({
            "group": group,
            "member": {"kind": "bot", "id": bot},
            "removed_by": owner,
        }),
    );
    push(
        EventKind::GroupGrantSet,
        Author::User(owner),
        serde_json::json!({
            "group": group,
            "principal": {"kind": "user", "id": member},
            "role": "post",
        }),
    );
    push(
        EventKind::GroupGrantRevoked,
        Author::User(owner),
        serde_json::json!({
            "group": group,
            "principal": {"kind": "user", "id": member},
        }),
    );
    push(
        EventKind::GroupStateChanged,
        Author::User(owner),
        serde_json::json!({"group": group}),
    );
    push(
        EventKind::GroupBoardSet,
        Author::User(owner),
        serde_json::json!({"group": group, "board": board}),
    );
    push(
        EventKind::GroupCanvasSaved,
        Author::User(owner),
        serde_json::json!({"group": group, "revision": 1, "content": "notes"}),
    );
    push(
        EventKind::TaskStateChanged,
        Author::User(owner),
        serde_json::json!({
            "task": task,
            "state": "claimed",
            "run": run,
            "bot": bot,
            "by": owner,
        }),
    );
    push(
        EventKind::BoardUpdated,
        Author::User(owner),
        serde_json::json!({"board": board, "name": "Updated"}),
    );
    push(
        EventKind::BoardDeleted,
        Author::User(owner),
        serde_json::json!({"board": board}),
    );
    push(
        EventKind::FileAdded,
        Author::User(owner),
        file_added(Id::new(), chat),
    );
    push(
        EventKind::PageRenamed,
        Author::User(owner),
        serde_json::json!({"page": page, "title": "Renamed"}),
    );
    push(
        EventKind::PageAccessChanged,
        Author::User(owner),
        serde_json::json!({
            "page": page,
            "previous": {"kind": "owner_only"},
            "access": {"kind": "people", "users": [member]},
        }),
    );
    push(
        EventKind::PagePublicLinkEnabled,
        Author::User(owner),
        serde_json::json!({"page": page, "token_hash": "ab".repeat(32)}),
    );
    push(
        EventKind::PagePublicLinkRevoked,
        Author::User(owner),
        serde_json::json!({"page": page, "token_hash": "ab".repeat(32)}),
    );
    push(
        EventKind::PageArchived,
        Author::User(owner),
        serde_json::json!({
            "page": archived_page,
            "bot": bot,
            "archived_by": owner,
        }),
    );
    push(
        EventKind::PageTransferred,
        Author::User(member),
        serde_json::json!({
            "page": transferred_page,
            "from": member,
            "to": owner,
            "access": {"kind": "people", "users": [owner]},
        }),
    );
    push(
        EventKind::UserTransferred,
        Author::User(owner),
        serde_json::json!({"to": member}),
    );
}

#[test]
fn a_users_approval_mode_is_a_state_delta() {
    let (base, owner, _bot, _chat) = vault_state();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::UserApprovalMode,
            Author::User(owner),
            serde_json::json!({"user": owner, "approval_mode": "never_ask"}),
            4,
        ),
    );
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert_eq!(delta.approval_modes.changes.len(), 1);
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);
    assert_eq!(
        direct.approval_mode(owner),
        neha::record::ApprovalMode::NeverAsk
    );
}

#[test]
fn a_provider_update_is_a_state_delta() {
    let (base, owner, _bot, _chat) = vault_state();
    let provider = Id::new();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ProviderAdded,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9000/v1",
                "models": [],
                "default_model": null,
            }),
            4,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ProviderUpdated,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "name": "Atlas",
                "enabled": false,
            }),
            5,
        ),
    );

    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert_eq!(
        delta.providers.changes.len(),
        1,
        "the add and its update coalesce into one Provider change"
    );
    let (changed, change) = &delta.providers.changes[0];
    assert_eq!(*changed, provider);
    let Change::Upsert(touch) = change else {
        panic!("a Provider update is an upsert");
    };
    assert_eq!(touch.seq, seq(5));
    assert_eq!(touch.value.name.as_deref(), Some("Atlas"));
    assert_eq!(touch.value.enabled, Some(false));
    assert_eq!(direct.providers[&provider].enabled, Some(false));
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);
}

#[test]
fn file_deleted_produces_a_files_removal_delta() {
    let (mut base, owner, _bot, _chat) = vault_state();
    let board = Id::new();
    apply_event(
        &mut base,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Library",
                "claimants": [],
                "tags": [],
                "standalone": true,
            }),
            4,
        ),
    )
    .expect("board created");
    let file = Id::new();
    apply_event(
        &mut base,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::FileAdded,
            Author::User(owner),
            serde_json::json!({
                "file": file,
                "chat": board,
                "name": "brief.pdf",
                "media_type": "application/pdf",
                "size": 128,
                "sha256": "a".repeat(64),
            }),
            5,
        ),
    )
    .expect("file added");
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::FileDeleted,
            Author::User(owner),
            serde_json::json!({ "file": file, "chat": board }),
            6,
        ),
    );
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert!(
        delta.files.changes.iter().any(|(key, change)| {
            *key == (file, board) && matches!(change, crate::state::history::HistoryChange::Delete)
        }),
        "FileDeleted must emit a HistoryChange::Delete for the File"
    );
    assert!(direct.files.get(board, file).is_none());
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);

    // Negative authority checks: removed User on an `everyone: Post` Board,
    // Bot author, Read-only member, archived Board, and legacy attached Board
    // are all refused by `apply_file_deleted`.
    let removed_user = Id::new();
    let reader_user = Id::new();
    let mut neg = base.clone();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::UserJoined,
            Author::User(removed_user),
            serde_json::json!({"display_name": "Ex", "is_admin": false}),
            6,
        ),
    )
    .unwrap();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::UserJoined,
            Author::User(reader_user),
            serde_json::json!({"display_name": "Reader", "is_admin": false}),
            7,
        ),
    )
    .unwrap();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::BoardGrantSet,
            Author::User(owner),
            serde_json::json!({"board": board, "principal": {"kind": "everyone"}, "role": "post"}),
            8,
        ),
    )
    .unwrap();
    let ex_file = Id::new();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::FileAdded,
            Author::User(removed_user),
            serde_json::json!({
                "file": ex_file, "chat": board, "name": "ex.txt",
                "media_type": "text/plain", "size": 4, "sha256": "b".repeat(64),
            }),
            9,
        ),
    )
    .unwrap();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::UserRemoved,
            Author::User(removed_user),
            serde_json::json!({"user": removed_user, "owner": owner}),
            10,
        ),
    )
    .unwrap();
    // Removed user cannot delete their file even when `everyone: post`.
    assert!(
        apply_event(
            &mut neg,
            &mut crate::state::ColdStore::complete(),
            &event(
                EventKind::FileDeleted,
                Author::User(removed_user),
                serde_json::json!({"file": ex_file, "chat": board}),
                11,
            ),
        )
        .is_err()
    );
    // Bot author cannot delete a Library File.
    assert!(
        apply_event(
            &mut neg,
            &mut crate::state::ColdStore::complete(),
            &event(
                EventKind::FileDeleted,
                Author::Bot(_bot),
                serde_json::json!({"file": ex_file, "chat": board}),
                11,
            ),
        )
        .is_err()
    );
    // Non-uploader Post member cannot delete another user's File.
    assert!(
        apply_event(
            &mut neg,
            &mut crate::state::ColdStore::complete(),
            &event(
                EventKind::FileDeleted,
                Author::User(reader_user),
                serde_json::json!({"file": ex_file, "chat": board}),
                11,
            ),
        )
        .is_err()
    );
    // Archived Board refuses even the Owner.
    let mut archived = neg.clone();
    apply_event(
        &mut archived,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::BoardArchived,
            Author::User(owner),
            serde_json::json!({"board": board, "archived": true}),
            11,
        ),
    )
    .unwrap();
    assert!(
        apply_event(
            &mut archived,
            &mut crate::state::ColdStore::complete(),
            &event(
                EventKind::FileDeleted,
                Author::User(owner),
                serde_json::json!({"file": ex_file, "chat": board}),
                12,
            ),
        )
        .is_err()
    );
    // Legacy non-standalone Board attached to a Group refuses FileDeleted.
    let legacy_board = Id::new();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": legacy_board, "owner": owner, "name": "Legacy Group"}),
            11,
        ),
    )
    .unwrap();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": legacy_board, "owner": owner, "name": "Legacy",
                "claimants": [], "tags": [], "standalone": false,
            }),
            12,
        ),
    )
    .unwrap();
    let legacy_file = Id::new();
    apply_event(
        &mut neg,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::FileAdded,
            Author::User(owner),
            serde_json::json!({
                "file": legacy_file, "chat": legacy_board, "name": "old.txt",
                "media_type": "text/plain", "size": 4, "sha256": "c".repeat(64),
            }),
            13,
        ),
    )
    .unwrap();
    assert!(
        apply_event(
            &mut neg,
            &mut crate::state::ColdStore::complete(),
            &event(
                EventKind::FileDeleted,
                Author::User(owner),
                serde_json::json!({"file": legacy_file, "chat": legacy_board}),
                14,
            ),
        )
        .is_err()
    );
}

#[test]
fn delta_test_registry_covers_every_event_kind() {
    let source = concat!(include_str!("overlay.rs"), include_str!("delta.rs"));
    for kind in EventKind::ALL {
        let name = format!("EventKind::{kind:?}");
        assert!(source.contains(&name), "missing delta path for {name}");
    }
}

#[test]
fn state_delta_covers_every_non_ephemeral_state_field() {
    const EPHEMERAL_STATE_FIELDS: &[&str] = &[];

    let state_source = include_str!("../mod.rs");
    let state_body = state_source
        .split("pub struct State {")
        .nth(1)
        .expect("State struct")
        .split("\n}\n\nimpl State")
        .next()
        .expect("State struct end");
    let state_fields = state_body
        .lines()
        .filter(|line| line.starts_with("    ") && !line.starts_with("        "))
        .filter(|line| {
            let line = line.trim();
            !line.starts_with("//") && !line.starts_with("#[")
        })
        .filter_map(|line| line.split_once(':'))
        .filter_map(|(declaration, _)| declaration.split_whitespace().next_back())
        .collect::<std::collections::BTreeSet<_>>();

    let access_source = include_str!("../access.rs");
    let collections = access_source
        .split("define_state_access! {")
        .nth(1)
        .expect("State collection specification")
        .split("\n}\n\nimpl StateAccess for State")
        .next()
        .expect("State collection specification end");
    let mut delta_fields = collections
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            for prefix in [
                "map ", "hmap ", "btree ", "vec ", "hvec ", "history ", "set ", "order ", "scalar ",
            ] {
                if let Some(rest) = line.strip_prefix(prefix) {
                    return rest.split_whitespace().next();
                }
            }
            None
        })
        .collect::<std::collections::BTreeSet<_>>();
    delta_fields.insert("group_threads");
    for cold in [
        "memories",
        "vault_requests",
        "vault_uses",
        "approvals",
        "compactions",
        "standing_firings",
    ] {
        assert!(
            !state_fields.contains(cold),
            "cold collection `{cold}` must stay out of State"
        );
        assert!(
            !delta_fields.contains(cold),
            "cold collection `{cold}` must stay out of StateDelta"
        );
    }

    assert!(
        delta_fields.is_subset(&state_fields),
        "StateDelta names fields absent from State: {:?}",
        delta_fields.difference(&state_fields).collect::<Vec<_>>()
    );
    let excluded = state_fields
        .difference(&delta_fields)
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let ephemeral = EPHEMERAL_STATE_FIELDS
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        excluded, ephemeral,
        "update the explicit runtime-ephemeral StateDelta exclusion list"
    );
    for field in EPHEMERAL_STATE_FIELDS {
        assert!(
            state_fields.contains(field),
            "State removed ephemeral field {field}"
        );
        assert!(
            !delta_fields.contains(field),
            "StateDelta contains ephemeral field {field}"
        );
    }
}

#[test]
fn file_added_delta_skips_untouched_messages_orders_and_history_iteration() {
    let owner = Id::new();
    let chat = Id::new();
    let mut base = State::default();
    bot_chat(&mut base, owner, Id::new(), chat, Id::new());
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": Id::new(), "chat": chat, "text": "hello"}),
        4,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::FileAdded,
        Author::User(owner),
        file_added(Id::new(), chat),
        5,
    ))
    .unwrap();
    let message = base.messages.iter().next().unwrap().clone();
    let file = base.files.iter().next().unwrap().clone();
    base.messages = HistoryCollection::from_complete((0..1_000_i64).map(|index| {
        let mut view = message.clone();
        view.id = Id::from_deterministic(10, &[&(index as u64).to_be_bytes()]);
        view.seq = seq(4 + index);
        view
    }));
    base.files = HistoryCollection::from_complete((0..1_000_i64).map(|index| {
        let mut view = file.clone();
        view.id = Id::from_deterministic(20, &[&(index as u64).to_be_bytes()]);
        view.seq = seq(5 + index);
        view
    }));

    let added = Id::new();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    probes::reset();
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::FileAdded,
            Author::User(owner),
            file_added(added, chat),
            200_004,
        ),
    )
    .unwrap();
    assert_eq!(probes::history_base_iterations(), 0);
    let delta = overlay.into_delta();
    assert_eq!(delta.files.changes.len(), 1);
    assert!(delta.messages.is_empty());
    assert!(delta.user_order.is_empty());
    assert!(delta.computer_order.is_empty());
    assert!(delta.group_order.is_empty());

    let mut patched = base.clone();
    probes::reset();
    delta.apply_to(&mut patched);
    assert_eq!(probes::vec_apply_calls(), 0);
    assert_eq!(probes::order_apply_calls(), 0);
    assert_eq!(probes::history_base_iterations(), 0);
    assert_eq!(patched.messages.len(), 1_000);
    assert_eq!(patched.files.len(), 1_001);
    assert_eq!(
        patched.files.get_keyed(&(added, chat)).unwrap().seq,
        seq(200_004)
    );
}

#[test]
fn file_scope_cascade_visits_only_the_removed_conversations_ids() {
    let scopes = (0..1_000).map(|_| Id::new()).collect::<Vec<_>>();
    let target = scopes[0];
    let base = State {
        files: HistoryCollection::from_complete((0..1_000_i64).map(|index| {
            let scope = if index < 3 {
                target
            } else {
                scopes[1 + index as usize % (scopes.len() - 1)]
            };
            history_file(
                Id::from_deterministic(30, &[&(index as u64).to_be_bytes()]),
                scope,
                index + 1,
            )
        })),
        ..State::default()
    };

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    probes::reset();
    overlay
        .remove_files_in_chats(&HashSet::from([target]), seq(200_005))
        .unwrap();
    assert_eq!(probes::history_scope_ids(), 3);
    let delta = overlay.into_delta();
    assert_eq!(delta.files.changes.len(), 3);
    assert!(
        delta
            .files
            .changes
            .values()
            .all(|change| matches!(change, crate::state::HistoryChange::Delete))
    );

    let complete = Id::new();
    let incomplete = Id::new();
    let partial = State {
        files: HistoryCollection::preloaded(
            [
                history_file(Id::new(), complete, 1),
                history_file(Id::new(), incomplete, 2),
            ],
            [complete],
        ),
        ..State::default()
    };
    let mut overlay = OverlayState::new(&partial, ReadSet::all());
    assert_eq!(
        overlay.remove_files_in_chats(&HashSet::from([complete, incomplete]), seq(3)),
        Err(HistoryError::IncompleteScope(incomplete))
    );
    assert!(overlay.clone().into_delta().files.is_empty());
}

#[test]
fn full_file_replay_and_patch_have_the_same_canonical_checksum() {
    let owner = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let user = Author::User(owner);
    let prefix = vec![
        event(
            EventKind::UserJoined,
            user,
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            2,
        ),
        event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            3,
        ),
        event(
            EventKind::ChatCreated,
            user,
            chat_created(chat, owner, bot),
            4,
        ),
    ];
    let mut base = State::default();
    for event in &prefix {
        base.apply(event).unwrap();
    }
    let file = Id::new();
    let patch = vec![
        event(EventKind::FileAdded, user, file_added(file, chat), 5),
        event(
            EventKind::MessageAdded,
            user,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "attached",
                "file": file,
            }),
            6,
        ),
        event(
            EventKind::BotDeleted,
            user,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            7,
        ),
    ];
    let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
    let plan =
        CommitPlan::build(&base, seq(4), patch.clone(), &wakeup, Timestamp::UNIX_EPOCH).unwrap();
    let mut patched = base.clone();
    let mut patched_wakeup = wakeup;
    plan.apply(seq(4), &mut patched, &mut patched_wakeup)
        .unwrap();

    let mut replayed = State::default();
    for event in prefix.into_iter().chain(patch) {
        replayed.apply(&event).unwrap();
    }
    assert!(patched.files.is_empty());
    assert_eq!(canonical_checksum(&replayed), canonical_checksum(&patched));
}

#[test]
fn bot_deletion_then_file_added_with_the_same_id_recreates_in_overlay_and_direct_state() {
    let owner = Id::new();
    let user = Author::User(owner);
    let mut base = State::default();
    a_user(&mut base, owner, 1);
    let bot = a_bot(&mut base, owner, 2);
    let survivor_bot = a_bot(&mut base, owner, 4);
    let computer = base.bots[&bot].computer;
    let old_chat = Id::new();
    let survivor_chat = Id::new();
    let new_chat = Id::new();
    for (seq, chat, chat_bot) in [(6, old_chat, bot), (7, survivor_chat, survivor_bot)] {
        base.apply(&event(
            EventKind::ChatCreated,
            user,
            chat_created(chat, owner, chat_bot),
            seq,
        ))
        .unwrap();
    }
    let file = Id::new();
    let survivor = Id::new();
    base.apply(&event(
        EventKind::FileAdded,
        user,
        file_added(file, old_chat),
        8,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::FileAdded,
        user,
        file_added(survivor, survivor_chat),
        9,
    ))
    .unwrap();

    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::BotDeleted,
            user,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            10,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": new_chat,
            }),
            11,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ChatCreated,
            user,
            chat_created(new_chat, owner, bot),
            12,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(EventKind::FileAdded, user, file_added(file, new_chat), 13),
    );

    assert_eq!(
        direct.files.iter().map(|file| file.id).collect::<Vec<_>>(),
        vec![survivor, file]
    );
    let recreated = direct.files.get_keyed(&(file, new_chat)).unwrap();
    assert_eq!((recreated.chat, recreated.seq), (new_chat, seq(13)));
    assert!(direct.files_of(old_chat, None).is_empty());
    assert_eq!(direct.files_of(new_chat, None).len(), 1);
    let delta = overlay.clone().into_delta();
    assert_eq!(delta.files.changes.len(), 2);
    assert!(matches!(
        delta.files.changes.get(&(file, old_chat)),
        Some(HistoryChange::Delete)
    ));
    assert!(matches!(
        delta.files.changes.get(&(file, new_chat)),
        Some(HistoryChange::Upsert(value))
            if value.chat == new_chat && value.seq == seq(13)
    ));

    let mut scoped = direct.clone();
    assert!(
        scoped
            .files
            .remove_scopes(&HashSet::from([old_chat]))
            .unwrap()
            .is_empty()
    );
    assert!(scoped.files.get_keyed(&(file, new_chat)).is_some());
    assert_eq!(
        scoped
            .files
            .remove_scopes(&HashSet::from([new_chat]))
            .unwrap()
            .len(),
        1
    );
    assert!(scoped.files.get_keyed(&(file, new_chat)).is_none());
}

#[test]
fn cross_chat_file_keys_survive_the_opposite_scope_delete() {
    let owner = Id::new();
    let user = Author::User(owner);
    let chat_a = Id::new();
    let chat_b = Id::new();
    let file = Id::new();
    let bot_a = Id::new();
    let mut base = State::default();
    bot_chat(&mut base, owner, bot_a, chat_a, Id::new());
    let bot_b = a_bot(&mut base, owner, 4);
    base.apply(&event(
        EventKind::ChatCreated,
        user,
        chat_created(chat_b, owner, bot_b),
        6,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::FileAdded,
        user,
        file_added(file, chat_a),
        7,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::FileAdded,
        user,
        file_added(file, chat_b),
        8,
    ))
    .unwrap();
    let encoded = serde_json::to_vec(&base).unwrap();
    let restored: State = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(restored.files.len(), 2);
    assert!(restored.files.get_keyed(&(file, chat_a)).is_some());
    assert!(restored.files.get_keyed(&(file, chat_b)).is_some());

    let delete_b = event(
        EventKind::BotDeleted,
        user,
        serde_json::json!({"bot": bot_b, "deleted_by": owner, "groups": []}),
        9,
    );
    let mut direct_b = base.clone();
    let mut overlay_b = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(&mut direct_b, &mut overlay_b, &delete_b);
    assert_eq!(direct_b.files.len(), 1);
    assert!(direct_b.files.get_keyed(&(file, chat_a)).is_some());
    assert!(direct_b.files.get_keyed(&(file, chat_b)).is_none());
    assert_eq!(overlay_b.materialize().files, direct_b.files);
    assert!(matches!(
        overlay_b
            .clone()
            .into_delta()
            .files
            .changes
            .get(&(file, chat_b)),
        Some(HistoryChange::Delete)
    ));
    let mut restored_b = restored.clone();
    restored_b.apply(&delete_b).unwrap();
    assert_state_eq_ignoring_ephemeral(&restored_b, &direct_b);

    let delete_a = event(
        EventKind::BotDeleted,
        user,
        serde_json::json!({"bot": bot_a, "deleted_by": owner, "groups": []}),
        9,
    );
    let mut direct_a = base.clone();
    let mut overlay_a = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(&mut direct_a, &mut overlay_a, &delete_a);
    assert_eq!(direct_a.files.len(), 1);
    assert!(direct_a.files.get_keyed(&(file, chat_a)).is_none());
    assert!(direct_a.files.get_keyed(&(file, chat_b)).is_some());
    assert_eq!(overlay_a.materialize().files, direct_a.files);
    assert!(matches!(
        overlay_a
            .clone()
            .into_delta()
            .files
            .changes
            .get(&(file, chat_a)),
        Some(HistoryChange::Delete)
    ));
    let mut restored_a = restored;
    restored_a.apply(&delete_a).unwrap();
    assert_state_eq_ignoring_ephemeral(&restored_a, &direct_a);
}

#[test]
fn user_removal_then_file_added_with_the_same_id_recreates_in_overlay_and_direct_state() {
    let owner = Id::new();
    let member = Id::new();
    let owner_user = Author::User(owner);
    let mut base = State::default();
    base.apply(&event(
        EventKind::UserJoined,
        owner_user,
        serde_json::json!({"display_name": "Owner", "is_admin": true}),
        1,
    ))
    .unwrap();
    a_user(&mut base, member, 2);
    let bot = a_bot(&mut base, owner, 3);
    base.apply(&event(
        EventKind::BotAccessChanged,
        owner_user,
        serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
        5,
    ))
    .unwrap();
    let member_chat = Id::new();
    let owner_chat = Id::new();
    base.apply(&event(
        EventKind::ChatCreated,
        Author::User(member),
        chat_created(member_chat, member, bot),
        6,
    ))
    .unwrap();
    let file = Id::new();
    let survivor = Id::new();
    base.apply(&event(
        EventKind::FileAdded,
        Author::User(member),
        file_added(file, member_chat),
        7,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::ChatCreated,
        owner_user,
        chat_created(owner_chat, owner, bot),
        8,
    ))
    .unwrap();
    base.apply(&event(
        EventKind::FileAdded,
        owner_user,
        file_added(survivor, owner_chat),
        9,
    ))
    .unwrap();

    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            10,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::FileAdded,
            owner_user,
            file_added(file, owner_chat),
            11,
        ),
    );

    assert_eq!(
        direct.files.iter().map(|file| file.id).collect::<Vec<_>>(),
        vec![survivor, file]
    );
    let recreated = direct.files.get_keyed(&(file, owner_chat)).unwrap();
    assert_eq!((recreated.chat, recreated.seq), (owner_chat, seq(11)));
    assert!(direct.files_of(member_chat, None).is_empty());
    assert_eq!(direct.files_of(owner_chat, None).len(), 2);
    let delta = overlay.clone().into_delta();
    assert_eq!(delta.files.changes.len(), 2);
    assert!(matches!(
        delta.files.changes.get(&(file, member_chat)),
        Some(HistoryChange::Delete)
    ));
    assert!(matches!(
        delta.files.changes.get(&(file, owner_chat)),
        Some(HistoryChange::Upsert(value))
            if value.chat == owner_chat && value.seq == seq(11)
    ));

    let mut scoped = direct.clone();
    assert!(
        scoped
            .files
            .remove_scopes(&HashSet::from([member_chat]))
            .unwrap()
            .is_empty()
    );
    assert!(scoped.files.get_keyed(&(file, owner_chat)).is_some());
    assert_eq!(
        scoped
            .files
            .remove_scopes(&HashSet::from([owner_chat]))
            .unwrap()
            .len(),
        2
    );
    assert!(scoped.files.get_keyed(&(file, owner_chat)).is_none());
}
