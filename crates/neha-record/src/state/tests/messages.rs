//! Message history: repeated cursors, point reads, compaction, and Threads.

use std::collections::HashSet;

use neha::record::{Author, EventKind};
use neha::seq::Seq;
use serde_json::json;

use super::*;
use crate::state::{
    ColdAccess, ColdDelta, HistoryChange, HistoryError, MessageLog, MessageView, ReadSet, required,
};

fn seq(value: i64) -> Seq {
    Seq::from_i64(value).unwrap()
}

fn message_view(id: Id, chat: Id, thread: Option<Id>, seq: Seq, text: &str) -> MessageView {
    MessageView {
        task_status: None,
        id,
        chat,
        author: Author::User(Id::new()),
        acting: None,
        text: text.to_owned(),
        file: None,
        files: Vec::new(),
        card: None,
        app_context: Vec::new(),
        at: neha::time::Timestamp::UNIX_EPOCH,
        seq,
        run: None,
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        thread_id: thread,
        reply_to: None,
        handoff: None,
        compacted: None,
        compacted_summary: None,
        run_summary: None,
        automation: None,
        source_channel: None,
    }
}

/// Applies one User `MessageAdded`.
fn add_message(state: &mut ReplayState, owner: Id, id: Id, chat: Id, text: &str, at: i64) {
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": id, "chat": chat, "text": text}),
            at,
        ))
        .unwrap();
}

#[test]
fn a_repeated_message_id_keeps_every_cursor_and_reads_the_oldest() {
    let (state, owner, _bot, chat) = vault_state();
    let mut state = state;
    let message = Id::new();
    add_message(&mut state, owner, message, chat, "first", 4);
    add_message(&mut state, owner, message, chat, "second", 5);

    let snapshot = state.cold_snapshot();
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(
        snapshot
            .messages
            .iter()
            .map(|view| (view.text.as_str(), view.seq))
            .collect::<Vec<_>>(),
        vec![("first", seq(4)), ("second", seq(5))]
    );
    // A point read keeps the old positional scan's earliest-cursor result.
    let earliest = state.message(message, chat).unwrap();
    assert_eq!((earliest.text.as_str(), earliest.seq), ("first", seq(4)));
    // Each cursor stays exactly addressable.
    assert_eq!(
        state.message_at(chat, seq(4)).unwrap().unwrap().text,
        "first"
    );
    assert_eq!(
        state.message_at(chat, seq(5)).unwrap().unwrap().text,
        "second"
    );
    assert_eq!(
        snapshot.messages.get(&(message, seq(5))).unwrap().text,
        "second"
    );
}

#[test]
fn a_compaction_accepts_an_earlier_cursor_of_a_repeated_message() {
    let (state, owner, bot, chat) = vault_state();
    let mut replay = state;
    let message = Id::new();
    add_message(&mut replay, owner, message, chat, "first", 4);

    let base = replay.clone();
    replay
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": message, "chat": chat, "text": "second"}),
            5,
        ))
        .unwrap();
    let compacted = acted_event(
        EventKind::ChatCompacted,
        Author::Bot(bot),
        owner,
        compaction(chat, bot, 4, "summary"),
        6,
    );
    replay.apply(&compacted).unwrap();
    assert_eq!(replay.compaction(chat).unwrap().up_to_seq, seq(4));
    assert_eq!(replay.cold_snapshot().messages.len(), 2);

    // The same events in one overlay batch materialize to the direct State.
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    for event in [
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": message, "chat": chat, "text": "second"}),
            5,
        ),
        compacted,
    ] {
        apply_event(&mut overlay, &mut cold, &event).unwrap();
    }
    assert_eq!(&overlay.materialize(), replay.hot());
    let cold_snapshot = cold.snapshot();
    let replay_cold = replay.cold_snapshot();
    assert_eq!(cold_snapshot.messages, replay_cold.messages);
    assert_eq!(cold_snapshot.compactions, replay_cold.compactions);
}

#[test]
fn a_repeated_group_reply_updates_its_thread_once_per_added_event() {
    let (state, owner, _bot, _chat) = vault_state();
    let mut base = state;
    let group = Id::new();
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        json!({"group": group, "owner": owner, "name": "Team"}),
        10,
    ))
    .unwrap();
    let root = Id::new();
    add_message(&mut base, owner, root, group, "root", 11);
    let reply = Id::new();
    let replies = [(12, "first reply"), (13, "second reply")];
    let mut direct = base.clone();
    for (at, text) in replies {
        direct
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": reply, "chat": group, "text": text, "reply_to": root}),
                at,
            ))
            .unwrap();
    }
    assert_eq!(direct.cold_snapshot().messages.len(), 3);
    let thread = &direct.threads_of(group)[0].thread;
    assert_eq!(
        thread.reply_count, 2,
        "every MessageAdded updates the Thread, not only the last per ID"
    );
    assert_eq!(thread.latest.as_ref().unwrap().preview, "second reply");
    assert_eq!(thread.last_activity_seq, seq(13));

    // One overlay batch and two split batches agree with the direct replay.
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    for (at, text) in replies {
        apply_event(
            &mut overlay,
            &mut cold,
            &event(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": reply, "chat": group, "text": text, "reply_to": root}),
                at,
            ),
        )
        .unwrap();
    }
    let mut split = base.clone();
    for (at, text) in replies {
        split
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": reply, "chat": group, "text": text, "reply_to": root}),
                at,
            ))
            .unwrap();
    }
    assert_eq!(&overlay.materialize(), split.hot());
    let cold_snapshot = cold.snapshot();
    let split_cold = split.cold_snapshot();
    assert_eq!(cold_snapshot.messages, split_cold.messages);
    assert_eq!(cold_snapshot.group_threads, split_cold.group_threads);
    assert_eq!(split, direct);
    assert_eq!(split.cold_snapshot().messages.len(), 3);
    assert_eq!(split.threads_of(group)[0].thread.reply_count, 2);
}

#[test]
fn a_partial_message_cursor_read_reports_not_loaded_with_the_existing_wording() {
    let chat = Id::new();
    let message = message_view(Id::new(), chat, None, seq(4), "hello");
    let snapshot = ColdSnapshot {
        messages: MessageLog::from_cold_read([], []),
        ..ColdSnapshot::new(seq(4))
    };
    let mut cold = ColdStore::from_snapshot(snapshot, ReadSet::all());
    cold.begin_event(seq(4));
    cold.push_message(message.clone());
    cold.commit_event();
    let error = cold.message_at(chat, seq(4)).unwrap_err();
    assert_eq!(error, HistoryError::NotLoaded(chat, seq(4)));
    assert_eq!(
        error.to_string(),
        format!("reducer read set omitted Messages ({chat:?}, {:?})", seq(4)),
        "an unloaded cursor must keep the reducer's NotLoaded wording"
    );

    let loaded = ColdSnapshot {
        messages: MessageLog::from_cold_read([message.clone()], []),
        ..ColdSnapshot::new(seq(4))
    };
    let cold = ColdStore::from_snapshot(loaded, ReadSet::all());
    assert_eq!(
        cold.message_at(chat, seq(4)),
        Err(HistoryError::NotLoaded(chat, seq(4))),
        "a present entity still needs its cursor in the cold read"
    );

    let complete = ColdSnapshot {
        messages: MessageLog::from_cold_read([message], [(chat, seq(4))]),
        ..ColdSnapshot::new(seq(4))
    };
    let cold = ColdStore::from_snapshot(complete, ReadSet::all());
    assert_eq!(
        cold.message_at(chat, seq(4)).unwrap().unwrap().text,
        "hello"
    );
}

#[test]
fn point_reads_outside_the_read_set_report_the_existing_not_loaded_wording() {
    let message = Id::new();
    let file = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let thread = Id::new();
    let cold = ColdStore::from_snapshot(ColdSnapshot::default(), ReadSet::default());
    assert_eq!(
        required(cold.message(message, chat), "absent"),
        Err(format!(
            "reducer read set omitted Messages {:?}",
            (message, chat)
        ))
    );
    assert_eq!(
        required(cold.file(&(file, chat)), "absent"),
        Err(format!("reducer read set omitted Files {:?}", (file, chat)))
    );
    assert_eq!(
        required(cold.group_thread(group, thread), "absent"),
        Err(format!(
            "reducer read set omitted group_threads {:?}",
            (group, thread)
        ))
    );
}

#[test]
fn message_log_get_at_uses_the_minimum_key_and_get_first_the_earliest_cursor() {
    let chat = Id::new();
    let first = Id::new();
    let second = Id::new();
    let mut ids = vec![first, second];
    ids.sort_unstable();
    let lower = ids[0];
    let higher = ids[1];
    let log = MessageLog::from_complete([
        message_view(higher, chat, None, seq(4), "higher"),
        message_view(lower, chat, None, seq(4), "lower"),
    ]);
    assert_eq!(
        log.get_at(chat, seq(4)).unwrap().unwrap().id,
        lower,
        "equal cursor keys break ties on the ID"
    );
    assert_eq!(
        log.iter().map(|message| message.id).collect::<Vec<_>>(),
        ids,
        "iteration uses the same cursor and ID order"
    );

    let repeated = MessageLog::from_complete([
        message_view(first, chat, None, seq(5), "later"),
        message_view(first, chat, None, seq(4), "earlier"),
    ]);
    assert_eq!(
        repeated.get_first(first, chat).unwrap().seq,
        seq(4),
        "a point read returns the earliest cursor of a repeated ID"
    );
}

#[test]
fn file_added_then_deleted_in_one_batch_keeps_the_last_projection_tombstone() {
    let (state, owner, _bot, _chat) = vault_state();
    let mut hot = state.hot().clone();
    let file = Id::new();
    let board = Id::new();
    let mut cold = ColdStore::from_snapshot(ColdSnapshot::default(), ReadSet::all());
    apply_event(
        &mut hot,
        &mut cold,
        &event(
            EventKind::BoardCreated,
            Author::User(owner),
            json!({
                "board": board,
                "owner": owner,
                "name": "Library",
                "standalone": true,
                "claimants": [],
                "tags": [],
            }),
            4,
        ),
    )
    .unwrap();
    apply_event(
        &mut hot,
        &mut cold,
        &event(
            EventKind::FileAdded,
            Author::User(owner),
            json!({
                "file": file,
                "chat": board,
                "name": "brief.pdf",
                "media_type": "application/pdf",
                "size": 3,
                "sha256": "a".repeat(64),
            }),
            5,
        ),
    )
    .unwrap();
    apply_event(
        &mut hot,
        &mut cold,
        &event(
            EventKind::FileDeleted,
            Author::User(owner),
            json!({"file": file, "chat": board}),
            6,
        ),
    )
    .unwrap();
    let delta: ColdDelta = cold.into_delta();
    assert!(
        delta.files.changes.is_empty(),
        "the net File state is absent"
    );
    let projection = delta.files.projection.get(&file).unwrap();
    assert_eq!(projection.seq, seq(6));
    assert_eq!(projection.value, None);
}

#[test]
fn message_added_delta_only_touches_the_new_message() {
    let (state, owner, _bot, chat) = vault_state();
    let mut hot = state.hot().clone();
    let template = message_view(Id::new(), chat, None, seq(4), "base");
    let snapshot = ColdSnapshot {
        messages: MessageLog::from_complete((0..1_000_i64).map(|index| {
            let mut view = template.clone();
            view.id = Id::from_deterministic(7, &[&(index as u64).to_be_bytes()]);
            view.seq = seq(4 + index);
            view
        })),
        ..ColdSnapshot::new(seq(4))
    };
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    let added = Id::new();
    apply_event(
        &mut hot,
        &mut cold,
        &event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": added, "chat": chat, "text": "new"}),
            200_004,
        ),
    )
    .unwrap();
    let delta = cold.into_delta();
    assert_eq!(delta.messages.changes.len(), 1);
    assert_eq!(delta.messages.projection.len(), 1);
    assert!(matches!(
        delta.messages.changes.get(&(added, seq(200_004))),
        Some(HistoryChange::Upsert(view)) if view.text == "new"
    ));

    let mut patched = snapshot;
    delta.apply_to(&mut patched);
    assert_eq!(patched.messages.len(), 1_001);
    assert_eq!(
        patched.messages.get_first(added, chat).unwrap().seq,
        seq(200_004)
    );
}

#[test]
fn a_message_scope_cascade_removes_every_cursor_of_one_id() {
    let (state, owner, _bot, chat) = vault_state();
    let mut state = state;
    let message = Id::new();
    add_message(&mut state, owner, message, chat, "first", 4);
    add_message(&mut state, owner, message, chat, "second", 5);
    let snapshot = state.cold_snapshot();
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    cold.begin_event(seq(6));
    cold.remove_messages_in_chats(&HashSet::from([chat]), seq(6));
    cold.commit_event();
    let delta = cold.into_delta();
    assert_eq!(delta.messages.changes.len(), 2);
    assert_eq!(delta.messages.projection.len(), 1);
    let mut patched = snapshot;
    delta.apply_to(&mut patched);
    assert!(patched.messages.is_empty());
    assert_eq!(state.cold_snapshot().messages.len(), 2);
}

#[test]
fn a_rejected_event_rolls_back_same_batch_message_and_thread_writes() {
    let (state, owner, bot, _chat) = vault_state();
    let mut replay = state;
    let group = Id::new();
    replay
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Team"}),
            10,
        ))
        .unwrap();
    let root = Id::new();
    add_message(&mut replay, owner, root, group, "root", 11);
    let hot = replay.hot().clone();
    let snapshot = replay.cold_snapshot();
    let read_set = ReadSet::default().with_message(root, group);
    let mut cold = ColdStore::from_snapshot(snapshot, read_set);
    let mut hot = hot;
    let reply = Id::new();
    let error = apply_event(
        &mut hot,
        &mut cold,
        &event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": reply, "chat": group, "text": "reply", "reply_to": root}),
            12,
        ),
    )
    .unwrap_err();
    assert!(
        error.contains("reducer read set omitted group_threads"),
        "an unloaded thread read fails the event: {error}"
    );
    assert!(
        cold.message_value(reply, group).is_none(),
        "the Message pushed before the rejected Thread read is rolled back"
    );
    assert!(cold.into_delta().messages.changes.is_empty());
    let _ = bot;
}
