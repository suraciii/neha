//! Owned StateDelta coalescing, sequence propagation, and direct-reducer A/B checks.

use std::collections::{HashMap, HashSet};

use neha::record::{Author, EventKind, RunStatus};
use neha::seq::Seq;
use sha2::{Digest, Sha256};

use super::overlay::{apply_both_cold_ok, apply_both_ok};
use super::*;
use crate::commit::CommitPlan;
use crate::state::overlay::{Change, GroupChange, probes};
use crate::state::{
    ColdAccess, ColdSnapshot, FileLog, FileView, HistoryChange, MessageLog, ReadSet, StateAccess,
    StateCollections, TaskView, WakeupState, required,
};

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
    let mut overlay = OverlayState::new(&base);
    overlay.begin_event(seq(4));
    let mut created = base.users[&owner].clone();
    created.id = absent;
    overlay.insert_user(absent, created);
    overlay.remove_user(&absent);
    overlay.commit_event();
    let delta = overlay.into_delta();
    assert!(delta.users.changes.is_empty());
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &base);

    let mut overlay = OverlayState::new(&base);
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

    let mut overlay = OverlayState::new(&base);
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
    let mut overlay = OverlayState::new(&empty);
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
    let mut overlay = OverlayState::new(&base);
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
    let mut overlay = OverlayState::new(&base);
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
    let mut overlay = OverlayState::new(&base);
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
    let mut overlay = OverlayState::new(&empty);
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
    let mut base = ReplayState::default();
    a_user(&mut base, owner, 0);
    for event in [
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            1,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": root, "chat": group, "text": "root"}),
            2,
        ),
        event(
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
        ),
        mcp_added(server, "server", 4),
    ] {
        base.apply(&event).unwrap();
    }
    let by = base.mcps[0].by;
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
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
        apply_event(&mut overlay, &mut cold, &event).unwrap();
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
    let cold_delta = cold.into_delta();
    assert_eq!(cold_delta.messages.changes.len(), 2);
    assert_eq!(cold_delta.group_threads.threads.len(), 1);
    let Change::Upsert(thread) = &cold_delta.group_threads.threads[0].1 else {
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
    let mut overlay = OverlayState::new(&base);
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
        apply_event(&mut base, &mut ColdStore::complete(), &change).unwrap();
    }
    base.groups.get_mut(&group).unwrap().board_id = Some(board);
    let scope = NotificationScope::Board { board };
    base.insert_notification_mute((owner, scope), true);
    base.insert_notification_mute((owner, NotificationScope::Space), true);
    let snapshot = ColdSnapshot {
        watermark: seq(11),
        messages: MessageLog::from_complete([serde_json::from_value(json!({
            "id": root, "chat": board, "author": author, "text": "Launch", "thread_id": root,
            "seq": seq(9), "at": Timestamp::UNIX_EPOCH,
        }))
        .unwrap()]),
        files: FileLog::from_complete([
            history_file(Id::new(), board, 10),
            history_file(Id::new(), group, 11),
        ]),
        group_threads: HashMap::from([(board, HashMap::new()), (group, HashMap::new())]),
        ..ColdSnapshot::new(seq(11))
    };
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
        assert!(
            apply_event(&mut base, &mut ColdStore::complete(), &invalid).is_err(),
            "an invalid Board deletion is refused"
        );
    }
    let deleted = delete(owner, readers.to_vec(), false);
    let run = Id::new();
    for status in [RunStatus::Running, RunStatus::Waiting] {
        base.chat_runs_entry(board).follow(run, seq(11), status);
        assert!(
            apply_event(&mut base, &mut ColdStore::complete(), &deleted).is_err(),
            "a Board with an active Run cannot be deleted"
        );
    }
    base.chat_runs_entry(board)
        .follow(run, seq(11), RunStatus::Succeeded);
    assert!(base.boards.contains_key(&board));
    assert!(!snapshot.messages.is_empty());
    let mut direct = ReplayState::from_snapshot(base.clone(), snapshot.clone());
    direct.apply(&deleted).unwrap();
    let mut overlay = OverlayState::new(&base);
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    apply_event(&mut overlay, &mut cold, &deleted).unwrap();
    assert_eq!(&overlay.materialize(), direct.hot());
    assert!(!direct.boards.contains_key(&board));
    assert!(!direct.cold_snapshot().group_threads.contains_key(&board));
    assert!(direct.chat_runs_index(&board).is_none());
    assert!(direct.cold_snapshot().messages.is_empty());
    assert_eq!(
        direct
            .cold_snapshot()
            .files
            .iter()
            .map(|file| file.chat)
            .collect::<Vec<_>>(),
        [group]
    );
    assert_eq!(direct.groups[&group].board_id, None);
    assert!(!direct.notification_mutes.contains_key(&(owner, scope)));
    assert!(direct.muted(owner, NotificationScope::Space));
    let cold_snapshot = cold.snapshot();
    assert_eq!(cold_snapshot.messages, direct.cold_snapshot().messages);
    assert_eq!(cold_snapshot.files, direct.cold_snapshot().files);
    assert_eq!(
        cold_snapshot.group_threads,
        direct.cold_snapshot().group_threads
    );
}

#[test]
fn replaying_an_unknown_board_deletion_still_detaches_stale_groups() {
    let (board, owner, group) = (Id::new(), Id::new(), Id::new());
    let mut base = ReplayState::default();
    a_user(&mut base, owner, 1);
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        2,
    ))
    .unwrap();
    base.hot_mut().groups.get_mut(&group).unwrap().board_id = Some(board);
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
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
    let mut base = ReplayState::default();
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
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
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
        apply_event(&mut overlay, &mut cold, &event).unwrap();
    }
    let delta = overlay.clone().into_delta();
    let cold_delta = cold.clone().into_delta();
    assert!(cold_delta.group_threads.threads.is_empty());
    assert_eq!(cold_delta.group_threads.groups.len(), 1);
    assert!(matches!(
        cold_delta.group_threads.groups[0].1,
        GroupChange::Delete { seq: deleted } if deleted == seq(4)
    ));
    assert_eq!(&delta.materialize(base.hot()), direct.hot());
    assert_eq!(&overlay.materialize(), direct.hot());
    let cold_snapshot = cold.snapshot();
    assert_eq!(
        cold_snapshot.group_threads,
        direct.cold_snapshot().group_threads
    );
    assert_eq!(cold_snapshot.messages, direct.cold_snapshot().messages);
    assert!(
        direct
            .cold_snapshot()
            .messages
            .iter()
            .any(|message| message.id == root)
    );

    let mut empty_hot = State::default();
    a_user(&mut empty_hot, owner, 0);
    let mut overlay = OverlayState::new(&empty_hot);
    let mut cold = ColdStore::complete();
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
        apply_event(&mut overlay, &mut cold, &event).unwrap();
    }
    let cold_delta = cold.into_delta();
    assert!(cold_delta.group_threads.groups.is_empty());
    assert!(cold_delta.group_threads.threads.is_empty());
}

#[test]
fn a_seeded_two_hundred_event_batch_materializes_to_the_direct_state() {
    let (base, owner, bot, chat) = vault_state();
    let base = base;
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
    assert_eq!(direct, generator);
    let wakeup = WakeupState::from_state(base.hot(), base.cold()).unwrap();
    let snapshot = ColdSnapshot {
        watermark: seq(3),
        ..base.cold_snapshot()
    };
    let plan = CommitPlan::build_with_snapshot(
        base.hot(),
        seq(3),
        events,
        &wakeup,
        Timestamp::UNIX_EPOCH,
        Some(snapshot.clone()),
    )
    .unwrap();
    let cold_delta = plan.cold_delta().clone();
    assert_eq!(&plan.state_delta().materialize(base.hot()), direct.hot());
    let mut applied = base.hot().clone();
    let mut applied_cold = snapshot;
    let mut applied_wakeup = wakeup;
    plan.apply(seq(3), &mut applied, &mut applied_wakeup)
        .unwrap();
    cold_delta.apply_to(&mut applied_cold);
    assert_eq!(&applied, direct.hot());
    let direct_cold = direct.cold_snapshot();
    assert_eq!(applied_cold.messages, direct_cold.messages);
    assert_eq!(applied_cold.files, direct_cold.files);
    assert_eq!(applied_cold.group_threads, direct_cold.group_threads);
    assert_eq!(applied_cold.compactions, direct_cold.compactions);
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
    let task = |id| TaskView {
        task: id,
        group,
        root_message: old_thread,
        origin_message: None,
        external_taint: None,
        thread: old_thread,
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
    let base_cold = ColdSnapshot {
        group_threads: HashMap::from([(group, HashMap::from([(old_thread, thread(old_thread))]))]),
        tasks: std::collections::BTreeMap::from([(old_task, task(old_task))]),
        ..ColdSnapshot::default()
    };

    let mut overlay = OverlayState::new(&base);
    let mut cold = ColdStore::from_snapshot(base_cold.clone(), ReadSet::all());
    overlay.begin_event(seq(4));
    cold.begin_event(seq(4));
    overlay.retain_user_order(|id| *id != old);
    overlay.push_user_order(new);
    overlay.remove_handoff_run(&old);
    overlay.insert_handoff_run(new);
    required(cold.task_mut(&old_task), "the Task")
        .unwrap()
        .tags
        .push("updated".to_owned());
    cold.insert_task(new_task, task(new_task));
    cold.remove_group_threads(group);
    cold.create_group_threads(group);
    cold.insert_group_thread(group, new_thread, thread(new_thread));
    overlay.commit_event();
    cold.commit_event();

    let delta = overlay.into_delta();
    let mut applied = base.clone();
    delta.apply_to(&mut applied);
    assert_state_eq_ignoring_ephemeral(&applied, &delta.materialize(&base));
    assert_eq!(applied.user_order, vec![new]);
    assert_eq!(applied.handoff_runs, HashSet::from([new]));
    let cold_delta = cold.into_delta();
    let mut applied_cold = base_cold.clone();
    cold_delta.apply_to(&mut applied_cold);
    assert!(applied_cold.tasks.contains_key(&new_task));
    assert_eq!(applied_cold.tasks[&old_task].tags, vec!["updated"]);
    assert_eq!(
        applied_cold
            .group_threads
            .get(&group)
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![new_thread]
    );
    assert_eq!(
        applied_cold.group_threads,
        cold_delta
            .group_threads
            .materialize(&base_cold.group_threads)
    );
    assert!(base_cold.group_threads[&group].contains_key(&old_thread));
}

#[test]
fn remaining_event_kinds_have_representative_successful_delta_paths() {
    let (state, owner, bot, chat) = vault_state();
    let mut direct = state;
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
        required(direct.cold_mut().page_mut(&page), "the Page")
            .unwrap()
            .view
            .access = PageAccess::People { users: vec![owner] };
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
    let base = direct.clone();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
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
        EventKind::TaskUpdated,
        Author::User(owner),
        serde_json::json!({"task": task, "tags": ["updated"]}),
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
        EventKind::BotTemplateLinkPublished,
        Author::User(owner),
        serde_json::json!({"bot": bot, "token_hash": "ab".repeat(32)}),
    );
    push(
        EventKind::BotTemplateLinkRevoked,
        Author::User(owner),
        serde_json::json!({"bot": bot}),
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
    let mut overlay = OverlayState::new(&base);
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
fn user_web_search_configuration_applies_and_coalesces_through_the_overlay() {
    let (base, owner, _bot, _chat) = vault_state();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let config = serde_json::json!({"mode": "prefer_native", "provider": "deepseek"});
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::UserWebSearchSet,
            Author::User(owner),
            serde_json::json!({"user": owner, "web_search": config}),
            4,
        ),
    );
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert_eq!(delta.user_web_search.changes.len(), 1);
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);
    let stored = direct
        .user_web_search(&owner)
        .expect("the configuration is recorded");
    assert_eq!(stored.mode, neha::surface::WebSearchMode::PreferNative);
    assert_eq!(
        stored.provider,
        neha::surface::WebSearchProviderKind::DeepSeek
    );
}

#[test]
fn space_web_search_configuration_rides_the_space_settings_delta() {
    let (base, owner, _bot, _chat) = vault_state();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({
                "welcome_bot": true,
                "standing_work_paused": false,
                "web_search": {"mode": "auto", "provider": "deepseek"},
            }),
            4,
        ),
    );
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    assert!(delta.space_web_search.value.is_some());
    assert_state_eq_ignoring_ephemeral(&delta.materialize(&base), &expected);
    let stored = direct
        .space_web_search()
        .expect("the configuration is recorded");
    assert_eq!(
        stored.provider,
        neha::surface::WebSearchProviderKind::DeepSeek
    );
}

#[test]
fn approval_exceptions_apply_coalesce_and_leave_with_their_user() {
    use neha::record::BUILTIN_PAYMENTS_EXCEPTION_ID;

    let owner = Id::new();
    let member = Id::new();
    let custom_late = "7d5c4b4a-0000-4000-8000-000000000001";
    let custom_early = "7d5c4b4a-0000-4000-8000-000000000002";
    let member_rule = "7d5c4b4a-0000-4000-8000-000000000003";
    let base = State::default();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let apply = |direct: &mut State, overlay: &mut OverlayState<'_>, event: Event| {
        apply_both_ok(direct, overlay, &event);
    };
    let added = |user: Id, id: &str, text: &str, created_at: i64, seq: i64| {
        event(
            EventKind::ApprovalExceptionAdded,
            Author::User(user),
            serde_json::json!({
                "user": user,
                "id": id,
                "effect": "ask",
                "text": text,
                "enabled": true,
                "created_at": created_at,
            }),
            seq,
        )
    };
    let toggled = |user: Id, id: &str, enabled: bool, seq: i64| {
        event(
            EventKind::ApprovalExceptionToggled,
            Author::User(user),
            serde_json::json!({"user": user, "id": id, "enabled": enabled}),
            seq,
        )
    };

    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::UserJoined,
            Author::User(member),
            serde_json::json!({"display_name": "Member", "is_admin": false}),
            2,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        added(owner, custom_late, "before emailing", 200, 3),
    );
    apply(
        &mut direct,
        &mut overlay,
        added(owner, custom_early, "before deleting", 100, 4),
    );
    apply(
        &mut direct,
        &mut overlay,
        toggled(owner, custom_late, false, 5),
    );
    apply(
        &mut direct,
        &mut overlay,
        toggled(owner, BUILTIN_PAYMENTS_EXCEPTION_ID, false, 6),
    );
    let disabled_builtin = direct
        .approval_exception_row(owner, BUILTIN_PAYMENTS_EXCEPTION_ID)
        .expect("turning the payment exception off stores its disabled row");
    assert!(!disabled_builtin.enabled);
    assert_eq!(disabled_builtin.effect, neha::record::RuleEffect::Ask);
    assert!(disabled_builtin.text.is_empty());
    assert_eq!(disabled_builtin.created_at, 0);
    apply(
        &mut direct,
        &mut overlay,
        toggled(owner, BUILTIN_PAYMENTS_EXCEPTION_ID, true, 7),
    );
    assert!(
        direct
            .approval_exception_row(owner, BUILTIN_PAYMENTS_EXCEPTION_ID)
            .is_none(),
        "turning the payment exception back on removes its override row"
    );
    apply(
        &mut direct,
        &mut overlay,
        added(member, member_rule, "ask before sharing", 150, 8),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            9,
        ),
    );

    assert_eq!(direct.custom_approval_exception_count(owner), 2);
    assert_eq!(direct.custom_approval_exception_count(member), 0);
    assert!(direct.approval_exception_row(member, member_rule).is_none());
    assert!(direct.has_approval_exception(owner, BUILTIN_PAYMENTS_EXCEPTION_ID));
    assert!(!direct.has_approval_exception(owner, "missing"));
    let exceptions = direct.approval_exceptions_of(owner);
    assert_eq!(
        exceptions
            .iter()
            .map(|exception| exception.id.as_str())
            .collect::<Vec<_>>(),
        vec![BUILTIN_PAYMENTS_EXCEPTION_ID, custom_early, custom_late]
    );
    assert!(exceptions[0].enabled);
    assert!(exceptions[1].enabled);
    assert!(!exceptions[2].enabled);
    assert_eq!(exceptions[1].text, "before deleting");
    let member_exceptions = direct.approval_exceptions_of(member);
    assert_eq!(member_exceptions.len(), 1);
    assert_eq!(member_exceptions[0].id, BUILTIN_PAYMENTS_EXCEPTION_ID);
    assert_eq!(
        direct.approval_exceptions,
        overlay.materialize().approval_exceptions
    );
}

#[test]
fn approval_exception_reducer_rejects_wrong_authors_duplicates_and_unknown_toggles() {
    use neha::record::BUILTIN_PAYMENTS_EXCEPTION_ID;

    let owner = Id::new();
    let other = Id::new();
    let mut state = State::default();
    for event in [
        event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ),
        event(
            EventKind::ApprovalExceptionAdded,
            Author::User(owner),
            serde_json::json!({
                "user": owner,
                "id": "custom-1",
                "effect": "ask",
                "text": "ask before emailing",
                "enabled": true,
                "created_at": 10,
            }),
            2,
        ),
    ] {
        state.apply(&event).expect("the setup event applies");
    }
    let duplicate = event(
        EventKind::ApprovalExceptionAdded,
        Author::User(owner),
        serde_json::json!({
            "user": owner,
            "id": "custom-1",
            "effect": "allow",
            "text": "another rule",
            "enabled": true,
            "created_at": 11,
        }),
        3,
    );
    assert!(state.apply(&duplicate).is_err());
    let unknown_toggle = event(
        EventKind::ApprovalExceptionToggled,
        Author::User(owner),
        serde_json::json!({"user": owner, "id": "missing", "enabled": false}),
        4,
    );
    assert!(state.apply(&unknown_toggle).is_err());
    let wrong_author = event(
        EventKind::ApprovalExceptionToggled,
        Author::User(other),
        serde_json::json!({
            "user": owner,
            "id": BUILTIN_PAYMENTS_EXCEPTION_ID,
            "enabled": false,
        }),
        5,
    );
    assert!(state.apply(&wrong_author).is_err());
    let removal = event(
        EventKind::ApprovalExceptionRemoved,
        Author::User(owner),
        serde_json::json!({"user": owner, "id": "custom-1"}),
        6,
    );
    state.apply(&removal).expect("removal applies");
    assert_eq!(state.custom_approval_exception_count(owner), 0);
}

#[test]
fn a_provider_update_is_a_state_delta() {
    let (base, owner, _bot, _chat) = vault_state();
    let provider = Id::new();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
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
    let (state, owner, bot, _chat) = vault_state();
    let mut base = state;
    let board = Id::new();
    base.apply(&event(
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
    ))
    .expect("board created");
    let file = Id::new();
    base.apply(&event(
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
    ))
    .expect("file added");
    let deleted = event(
        EventKind::FileDeleted,
        Author::User(owner),
        serde_json::json!({ "file": file, "chat": board }),
        6,
    );
    let mut direct = base.clone();
    direct.apply(&deleted).unwrap();
    assert!(direct.cold_snapshot().files.get(board, file).is_none());

    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    apply_event(&mut overlay, &mut cold, &deleted).unwrap();
    let expected = overlay.materialize();
    let delta = overlay.into_delta();
    let cold_delta = cold.clone().into_delta();
    assert!(
        matches!(
            cold_delta.files.changes.get(&(file, board)),
            Some(HistoryChange::Delete)
        ),
        "FileDeleted must emit a HistoryChange::Delete for the File"
    );
    assert!(cold.snapshot().files.get(board, file).is_none());
    assert_state_eq_ignoring_ephemeral(&delta.materialize(base.hot()), &expected);
    assert_eq!(&expected, direct.hot());

    // Negative authority checks: removed User on an `everyone: Post` Board,
    // Bot author, Read-only member, archived Board, and legacy attached Board
    // are all refused by `apply_file_deleted`.
    let removed_user = Id::new();
    let reader_user = Id::new();
    let mut neg = base.clone();
    for event in [
        event(
            EventKind::UserJoined,
            Author::User(removed_user),
            serde_json::json!({"display_name": "Ex", "is_admin": false}),
            6,
        ),
        event(
            EventKind::UserJoined,
            Author::User(reader_user),
            serde_json::json!({"display_name": "Reader", "is_admin": false}),
            7,
        ),
        event(
            EventKind::BoardGrantSet,
            Author::User(owner),
            serde_json::json!({"board": board, "principal": {"kind": "everyone"}, "role": "post"}),
            8,
        ),
    ] {
        neg.apply(&event).unwrap();
    }
    let ex_file = Id::new();
    neg.apply(&event(
        EventKind::FileAdded,
        Author::User(removed_user),
        serde_json::json!({
            "file": ex_file, "chat": board, "name": "ex.txt",
            "media_type": "text/plain", "size": 4, "sha256": "b".repeat(64),
        }),
        9,
    ))
    .unwrap();
    neg.apply(&event(
        EventKind::UserRemoved,
        Author::User(removed_user),
        serde_json::json!({"user": removed_user, "owner": owner}),
        10,
    ))
    .unwrap();
    // Removed user cannot delete their file even when `everyone: post`.
    assert!(
        neg.apply(&event(
            EventKind::FileDeleted,
            Author::User(removed_user),
            serde_json::json!({"file": ex_file, "chat": board}),
            11,
        ))
        .is_err()
    );
    // Bot author cannot delete a Library File.
    assert!(
        neg.apply(&event(
            EventKind::FileDeleted,
            Author::Bot(bot),
            serde_json::json!({"file": file, "chat": board}),
            11,
        ))
        .is_err()
    );
    // Non-uploader Post member cannot delete another user's File.
    assert!(
        neg.apply(&event(
            EventKind::FileDeleted,
            Author::User(reader_user),
            serde_json::json!({"file": file, "chat": board}),
            11,
        ))
        .is_err()
    );
    // Archived Board refuses even the Owner.
    let mut archived = neg.clone();
    archived
        .apply(&event(
            EventKind::BoardArchived,
            Author::User(owner),
            serde_json::json!({"board": board, "archived": true}),
            11,
        ))
        .unwrap();
    assert!(
        archived
            .apply(&event(
                EventKind::FileDeleted,
                Author::User(owner),
                serde_json::json!({"file": file, "chat": board}),
                12,
            ))
            .is_err()
    );
    // Legacy non-standalone Board attached to a Group refuses FileDeleted.
    let legacy_board = Id::new();
    neg.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": legacy_board, "owner": owner, "name": "Legacy Group"}),
        11,
    ))
    .unwrap();
    neg.apply(&event(
        EventKind::BoardCreated,
        Author::User(owner),
        serde_json::json!({
            "board": legacy_board, "owner": owner, "name": "Legacy",
            "claimants": [], "tags": [], "standalone": false,
        }),
        12,
    ))
    .unwrap();
    let legacy_file = Id::new();
    neg.apply(&event(
        EventKind::FileAdded,
        Author::User(owner),
        serde_json::json!({
            "file": legacy_file, "chat": legacy_board, "name": "old.txt",
            "media_type": "text/plain", "size": 4, "sha256": "c".repeat(64),
        }),
        13,
    ))
    .unwrap();
    assert!(
        neg.apply(&event(
            EventKind::FileDeleted,
            Author::User(owner),
            serde_json::json!({"file": legacy_file, "chat": legacy_board}),
            14,
        ))
        .is_err()
    );
}

#[test]
fn labs_overrides_overlay_and_direct_state_match_across_set_reset_and_user_removal() {
    let owner = Id::new();
    let member = Id::new();
    let base = State::default();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let apply = |direct: &mut State, overlay: &mut OverlayState<'_>, event: Event| {
        apply_both_ok(direct, overlay, &event);
    };

    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::UserJoined,
            Author::User(member),
            serde_json::json!({"display_name": "Member", "is_admin": false}),
            2,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::LabsFlagSet,
            Author::User(owner),
            serde_json::json!({"scope": "space", "key": "retired_space_lab", "enabled": true}),
            3,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::LabsFlagSet,
            Author::User(member),
            serde_json::json!({
                "scope": "user",
                "user": member,
                "key": "test_user_lab",
                "enabled": true,
            }),
            4,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::LabsFlagSet,
            Author::User(owner),
            serde_json::json!({"scope": "space", "key": "retired_space_lab", "enabled": null}),
            5,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::LabsFlagSet,
            Author::User(owner),
            serde_json::json!({"scope": "space", "key": "test_space_lab", "enabled": false}),
            6,
        ),
    );
    apply(
        &mut direct,
        &mut overlay,
        event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            7,
        ),
    );

    assert_eq!(direct.space_lab_override("retired_space_lab"), None);
    assert_eq!(direct.space_lab_override("test_space_lab"), Some(false));
    assert_eq!(direct.user_lab_override(member, "test_user_lab"), None);
    assert_eq!(direct.labs_overrides, overlay.materialize().labs_overrides);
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
    let delta_fields = collections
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
    for cold in [
        "memories",
        "vault_requests",
        "vault_uses",
        "approvals",
        "compactions",
        "standing_firings",
        "messages",
        "files",
        "group_threads",
        "pages",
        "page_acls",
        "tasks",
        "terminal_runs",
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
    let (state, owner, _bot, chat) = vault_state();
    let mut replay = state;
    replay
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": chat, "text": "hello"}),
            4,
        ))
        .unwrap();
    replay
        .apply(&event(
            EventKind::FileAdded,
            Author::User(owner),
            file_added(Id::new(), chat),
            5,
        ))
        .unwrap();
    let base = replay.cold_snapshot();
    let message = base.messages.iter().next().unwrap().clone();
    let file = base.files.iter().next().unwrap().clone();
    let snapshot = ColdSnapshot {
        messages: MessageLog::from_complete((0..1_000_i64).map(|index| {
            let mut view = message.clone();
            view.id = Id::from_deterministic(10, &[&(index as u64).to_be_bytes()]);
            view.seq = seq(4 + index);
            view
        })),
        files: FileLog::from_complete((0..1_000_i64).map(|index| {
            let mut view = file.clone();
            view.id = Id::from_deterministic(20, &[&(index as u64).to_be_bytes()]);
            view.seq = seq(5 + index);
            view
        })),
        ..base
    };
    let hot = replay.hot().clone();

    let added = Id::new();
    let mut overlay = OverlayState::new(&hot);
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    probes::reset();
    apply_event(
        &mut overlay,
        &mut cold,
        &event(
            EventKind::FileAdded,
            Author::User(owner),
            file_added(added, chat),
            200_004,
        ),
    )
    .unwrap();
    let delta = overlay.into_delta();
    let cold_delta = cold.into_delta();
    assert_eq!(cold_delta.files.changes.len(), 1);
    assert!(cold_delta.messages.is_empty());
    assert!(delta.user_order.is_empty());
    assert!(delta.computer_order.is_empty());
    assert!(delta.group_order.is_empty());

    let mut patched = snapshot.clone();
    cold_delta.apply_to(&mut patched);
    assert_eq!(patched.messages.len(), 1_000);
    assert_eq!(patched.files.len(), 1_001);
    assert_eq!(
        patched.files.get_keyed(&(added, chat)).unwrap().seq,
        seq(200_004)
    );
    let mut patched_hot = hot.clone();
    probes::reset();
    delta.apply_to(&mut patched_hot);
    assert_eq!(probes::vec_apply_calls(), 0);
    assert_eq!(probes::order_apply_calls(), 0);
    assert_eq!(patched_hot, hot);
}

#[test]
fn file_scope_cascade_visits_only_the_removed_conversations_ids() {
    let scopes = (0..1_000).map(|_| Id::new()).collect::<Vec<_>>();
    let target = scopes[0];
    let snapshot = ColdSnapshot {
        files: FileLog::from_complete((0..1_000_i64).map(|index| {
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
        ..ColdSnapshot::default()
    };

    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    cold.begin_event(seq(200_005));
    cold.remove_files_in_chats(&HashSet::from([target]), seq(200_005));
    cold.commit_event();
    let delta = cold.into_delta();
    assert_eq!(delta.files.changes.len(), 3);
    assert!(
        delta
            .files
            .changes
            .values()
            .all(|change| matches!(change, HistoryChange::Delete))
    );
    let mut patched = snapshot.clone();
    delta.apply_to(&mut patched);
    assert_eq!(patched.files.len(), 997);
    assert!(patched.files.iter().all(|file| file.chat != target));
    assert_eq!(snapshot.files.len(), 1_000);

    let complete = Id::new();
    let incomplete = Id::new();
    let partial = ColdSnapshot {
        files: FileLog::from_cold_read(
            [
                history_file(Id::new(), complete, 1),
                history_file(Id::new(), incomplete, 2),
            ],
            [],
        ),
        ..ColdSnapshot::default()
    };
    let mut cold = ColdStore::from_snapshot(partial, ReadSet::all());
    cold.begin_event(seq(3));
    cold.remove_files_in_chats(&HashSet::from([complete, incomplete]), seq(3));
    cold.commit_event();
    let delta = cold.into_delta();
    assert_eq!(delta.files.changes.len(), 2);
    assert!(
        delta
            .files
            .changes
            .values()
            .all(|change| matches!(change, HistoryChange::Delete))
    );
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
    let mut base = ReplayState::default();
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
    let snapshot = base.cold_snapshot();
    let wakeup = WakeupState::from_state(base.hot(), base.cold()).unwrap();
    let plan = CommitPlan::build_with_snapshot(
        base.hot(),
        seq(4),
        patch.clone(),
        &wakeup,
        Timestamp::UNIX_EPOCH,
        Some(snapshot.clone()),
    )
    .unwrap();
    let cold_delta = plan.cold_delta().clone();
    let mut patched = base.hot().clone();
    let mut patched_wakeup = wakeup;
    plan.apply(seq(4), &mut patched, &mut patched_wakeup)
        .unwrap();
    let mut patched_cold = snapshot;
    cold_delta.apply_to(&mut patched_cold);

    let mut replayed = base;
    for event in patch {
        replayed.apply(&event).unwrap();
    }
    assert!(patched_cold.files.is_empty());
    assert!(patched_cold.messages.is_empty());
    assert_eq!(
        canonical_checksum(replayed.hot()),
        canonical_checksum(&patched)
    );
    let replayed_cold = replayed.cold_snapshot();
    assert_eq!(patched_cold.messages, replayed_cold.messages);
    assert_eq!(patched_cold.files, replayed_cold.files);
    assert_eq!(patched_cold.group_threads, replayed_cold.group_threads);
    assert_eq!(patched_cold.compactions, replayed_cold.compactions);
}

#[test]
fn bot_deletion_then_file_added_with_the_same_id_recreates_in_overlay_and_direct_state() {
    let owner = Id::new();
    let user = Author::User(owner);
    let mut base = ReplayState::default();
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
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    for event in [
        event(
            EventKind::BotDeleted,
            user,
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            10,
        ),
        event(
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
        event(
            EventKind::ChatCreated,
            user,
            chat_created(new_chat, owner, bot),
            12,
        ),
        event(EventKind::FileAdded, user, file_added(file, new_chat), 13),
    ] {
        apply_both_cold_ok(&mut direct, &mut overlay, &mut cold, &event);
    }

    let snapshot = direct.cold_snapshot();
    assert_eq!(
        snapshot
            .files
            .iter()
            .map(|file| file.id)
            .collect::<Vec<_>>(),
        vec![survivor, file]
    );
    let recreated = snapshot.files.get_keyed(&(file, new_chat)).unwrap();
    assert_eq!((recreated.chat, recreated.seq), (new_chat, seq(13)));
    assert!(direct.files_of(old_chat, None).is_empty());
    assert_eq!(direct.files_of(new_chat, None).len(), 1);
    let cold_delta = cold.into_delta();
    assert_eq!(cold_delta.files.changes.len(), 2);
    assert!(matches!(
        cold_delta.files.changes.get(&(file, old_chat)),
        Some(HistoryChange::Delete)
    ));
    assert!(matches!(
        cold_delta.files.changes.get(&(file, new_chat)),
        Some(HistoryChange::Upsert(value))
            if value.chat == new_chat && value.seq == seq(13)
    ));

    let mut scoped = snapshot.files.clone();
    assert!(scoped.remove_scopes(&HashSet::from([old_chat])).is_empty());
    assert!(scoped.get_keyed(&(file, new_chat)).is_some());
    assert_eq!(scoped.remove_scopes(&HashSet::from([new_chat])).len(), 1);
    assert!(scoped.get_keyed(&(file, new_chat)).is_none());
}

#[test]
fn cross_chat_file_keys_survive_the_opposite_scope_delete() {
    let owner = Id::new();
    let user = Author::User(owner);
    let chat_a = Id::new();
    let chat_b = Id::new();
    let file = Id::new();
    let bot_a = Id::new();
    let mut base = ReplayState::default();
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
    let snapshot = base.cold_snapshot();
    assert_eq!(snapshot.files.len(), 2);
    assert!(snapshot.files.get_keyed(&(file, chat_a)).is_some());
    assert!(snapshot.files.get_keyed(&(file, chat_b)).is_some());

    let delete_b = event(
        EventKind::BotDeleted,
        user,
        serde_json::json!({"bot": bot_b, "deleted_by": owner, "groups": []}),
        9,
    );
    let mut direct_b = base.clone();
    let mut overlay_b = OverlayState::new(base.hot());
    let mut cold_b = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    apply_both_cold_ok(&mut direct_b, &mut overlay_b, &mut cold_b, &delete_b);
    let direct_b_files = direct_b.cold_snapshot().files;
    assert_eq!(direct_b_files.len(), 1);
    assert!(direct_b_files.get_keyed(&(file, chat_a)).is_some());
    assert!(direct_b_files.get_keyed(&(file, chat_b)).is_none());
    assert_eq!(cold_b.snapshot().files, direct_b_files);
    assert!(matches!(
        cold_b
            .clone()
            .into_delta()
            .files
            .changes
            .get(&(file, chat_b)),
        Some(HistoryChange::Delete)
    ));

    let delete_a = event(
        EventKind::BotDeleted,
        user,
        serde_json::json!({"bot": bot_a, "deleted_by": owner, "groups": []}),
        9,
    );
    let mut direct_a = base.clone();
    let mut overlay_a = OverlayState::new(base.hot());
    let mut cold_a = ColdStore::from_snapshot(snapshot, ReadSet::all());
    apply_both_cold_ok(&mut direct_a, &mut overlay_a, &mut cold_a, &delete_a);
    let direct_a_files = direct_a.cold_snapshot().files;
    assert_eq!(direct_a_files.len(), 1);
    assert!(direct_a_files.get_keyed(&(file, chat_a)).is_none());
    assert!(direct_a_files.get_keyed(&(file, chat_b)).is_some());
    assert_eq!(cold_a.snapshot().files, direct_a_files);
    assert!(matches!(
        cold_a
            .clone()
            .into_delta()
            .files
            .changes
            .get(&(file, chat_a)),
        Some(HistoryChange::Delete)
    ));
}

#[test]
fn user_removal_then_file_added_with_the_same_id_recreates_in_overlay_and_direct_state() {
    let owner = Id::new();
    let member = Id::new();
    let owner_user = Author::User(owner);
    let mut base = ReplayState::default();
    base.apply(&event(
        EventKind::UserJoined,
        owner_user,
        serde_json::json!({"display_name": "Owner", "is_admin": true}),
        1,
    ))
    .unwrap();
    a_user(&mut base, member, 2);
    let bot = a_bot(&mut base, owner, 3);
    let member_chat = Id::new();
    let owner_chat = Id::new();
    let file = Id::new();
    let survivor = Id::new();
    for event in [
        event(
            EventKind::BotAccessChanged,
            owner_user,
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            5,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(member),
            chat_created(member_chat, member, bot),
            6,
        ),
        event(
            EventKind::FileAdded,
            Author::User(member),
            file_added(file, member_chat),
            7,
        ),
        event(
            EventKind::ChatCreated,
            owner_user,
            chat_created(owner_chat, owner, bot),
            8,
        ),
        event(
            EventKind::FileAdded,
            owner_user,
            file_added(survivor, owner_chat),
            9,
        ),
    ] {
        base.apply(&event).unwrap();
    }

    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    for event in [
        event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            10,
        ),
        event(
            EventKind::FileAdded,
            owner_user,
            file_added(file, owner_chat),
            11,
        ),
    ] {
        apply_both_cold_ok(&mut direct, &mut overlay, &mut cold, &event);
    }

    let snapshot = direct.cold_snapshot();
    assert_eq!(
        snapshot
            .files
            .iter()
            .map(|file| file.id)
            .collect::<Vec<_>>(),
        vec![survivor, file]
    );
    let recreated = snapshot.files.get_keyed(&(file, owner_chat)).unwrap();
    assert_eq!((recreated.chat, recreated.seq), (owner_chat, seq(11)));
    assert!(direct.files_of(member_chat, None).is_empty());
    assert_eq!(direct.files_of(owner_chat, None).len(), 2);
    let cold_delta = cold.into_delta();
    assert_eq!(cold_delta.files.changes.len(), 2);
    assert!(matches!(
        cold_delta.files.changes.get(&(file, member_chat)),
        Some(HistoryChange::Delete)
    ));
    assert!(matches!(
        cold_delta.files.changes.get(&(file, owner_chat)),
        Some(HistoryChange::Upsert(value))
            if value.chat == owner_chat && value.seq == seq(11)
    ));

    let mut scoped = snapshot.files.clone();
    assert!(
        scoped
            .remove_scopes(&HashSet::from([member_chat]))
            .is_empty()
    );
    assert!(scoped.get_keyed(&(file, owner_chat)).is_some());
    assert_eq!(scoped.remove_scopes(&HashSet::from([owner_chat])).len(), 2);
    assert!(scoped.get_keyed(&(file, owner_chat)).is_none());
}

#[test]
fn evict_removes_hot_keys_and_carries_the_final_value_for_projection() {
    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let run = Id::new();
    let question = Id::new();
    let card = Id::new();
    let mut replay = ReplayState::default();
    replay
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut replay, owner, bot, chat, computer);
    let data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    replay
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    replay
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    replay
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": card,
                "chat": chat,
                "text": "Continue?",
                "run": run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
            6,
        ))
        .unwrap();
    replay
        .apply(&acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "question": question,
                "message": card,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "question-call",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
            7,
        ))
        .unwrap();
    let base = replay.hot().clone();
    let mut overlay = OverlayState::new(&base);
    overlay.run_mut(&run).unwrap().status = RunStatus::Succeeded;
    overlay.question_mut(&question).unwrap().closed = true;
    overlay.evict_run(&run);
    overlay.evict_question(&question);
    assert!(overlay.run(&run).is_none());
    assert!(overlay.question(&question).is_none());

    let delta = overlay.into_delta();
    match delta
        .runs
        .changes
        .iter()
        .find_map(|(id, change)| (*id == run).then_some(change))
    {
        Some(Change::Evict(touch)) => {
            assert_eq!(touch.value.status, RunStatus::Succeeded);
            assert_eq!(touch.value.id, run);
        }
        other => panic!("expected an evicted Run after-image, got {other:?}"),
    }
    match delta
        .questions
        .changes
        .iter()
        .find_map(|(id, change)| (*id == question).then_some(change))
    {
        Some(Change::Evict(touch)) => {
            assert!(touch.value.closed);
            assert_eq!(touch.value.question, question);
        }
        other => panic!("expected an evicted Question after-image, got {other:?}"),
    }
    let mut applied = base;
    delta.apply_to(&mut applied);
    assert!(!applied.runs.contains_key(&run));
    assert!(!applied.questions.contains_key(&question));
}

#[test]
fn event_checkpoints_are_optional_but_remain_the_default_contract() {
    let base = State::default();
    probes::reset();
    let mut overlay = OverlayState::new(&base).with_event_checkpoints(false);
    overlay.begin_event(seq(4));
    assert_eq!(
        probes::checkpoint_calls(),
        0,
        "a caller that discards the overlay pays no per-event checkpoint clone"
    );
    overlay.set_standing_work_paused(true);
    overlay.commit_event();
    assert!(overlay.standing_work_paused());

    probes::reset();
    let mut rollback = OverlayState::new(&base);
    rollback.begin_event(seq(4));
    assert_eq!(probes::checkpoint_calls(), 1);
    rollback.set_standing_work_paused(true);
    rollback.rollback_event();
    assert!(
        !rollback.standing_work_paused(),
        "the default checkpoint still rolls a rejected event back"
    );
    rollback.commit_event();

    probes::reset();
    let mut cold = crate::state::ColdStore::complete().with_event_checkpoints(false);
    cold.begin_event(seq(4));
    cold.commit_event();
    assert_eq!(probes::checkpoint_calls(), 0);

    probes::reset();
    let mut cold = crate::state::ColdStore::complete();
    cold.begin_event(seq(4));
    assert_eq!(probes::checkpoint_calls(), 1);
    cold.commit_event();
}

#[test]
fn changing_a_provider_protocol_reclassifies_its_models_speech() {
    let (mut state, owner, _bot, _chat) = vault_state();
    let provider = Id::new();
    let whisper = Id::new();
    state
        .apply(&event(
            EventKind::ProviderAdded,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9000/v1",
                "models": [{
                    "id": whisper,
                    "name": "whisper-1",
                    "context_limit": 16_000,
                    "max_output": 2_000,
                    "reads_images": false,
                    "thinks": false,
                    "tools": false,
                    "thinking_levels": [],
                }],
                "default_model": null,
            }),
            4,
        ))
        .expect("the Provider applies");
    assert_eq!(
        state.models[&whisper].speech,
        Some(neha::model::SpeechRole::Transcribe),
        "an OpenAI-compatible Provider offers its speech Model"
    );

    // Switching the protocol commits on its own: the command refuses to mix a
    // Provider field with a Model change, so no models-updated event follows.
    state
        .apply(&event(
            EventKind::ProviderUpdated,
            Author::User(owner),
            serde_json::json!({"provider": provider, "protocol": "anthropic_messages"}),
            5,
        ))
        .expect("the protocol edit applies");

    // Anthropic Messages serves no speech endpoint, so the role the protocol
    // can no longer serve must leave the projection; a hydrated table reads
    // the projected protocol and would otherwise disagree with this replay.
    assert_eq!(
        state.models[&whisper].speech, None,
        "a protocol with no speech endpoint offers no speech role"
    );

    // Switching back restores it, proving the role follows the protocol rather
    // than being dropped once.
    state
        .apply(&event(
            EventKind::ProviderUpdated,
            Author::User(owner),
            serde_json::json!({"provider": provider, "protocol": "openai_responses"}),
            6,
        ))
        .expect("the protocol edit applies");
    assert_eq!(
        state.models[&whisper].speech,
        Some(neha::model::SpeechRole::Transcribe)
    );
}
