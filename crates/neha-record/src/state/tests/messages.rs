//! Message history: repeated cursors, point reads, compaction, and Threads.

use std::collections::HashSet;

use neha::record::{Author, EventKind};
use neha::seq::Seq;
use serde_json::json;

use super::*;
use crate::state::history::HistoryError;
use crate::state::overlay::probes;
use crate::state::{HistoryCollection, MessageView, StateCollections};

fn seq(value: i64) -> Seq {
    Seq::from_i64(value).unwrap()
}

/// Applies one User `MessageAdded`.
fn add_message(state: &mut State, owner: Id, id: Id, chat: Id, text: &str, at: i64) {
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
    let (mut state, owner, _bot, chat) = vault_state();
    let message = Id::new();
    add_message(&mut state, owner, message, chat, "first", 4);
    add_message(&mut state, owner, message, chat, "second", 5);

    assert_eq!(state.messages.len(), 2);
    assert_eq!(
        state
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
        state.messages.get(&(message, seq(5))).unwrap().text,
        "second"
    );
}

#[test]
fn a_compaction_accepts_an_earlier_cursor_of_a_repeated_message() {
    let (state, owner, bot, chat) = vault_state();
    let mut state = ReplayState::from_snapshot(state, ColdSnapshot::default());
    let message = Id::new();
    add_message(&mut state, owner, message, chat, "first", 4);

    let base = state.hot().clone();
    state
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
    state.apply(&compacted).unwrap();
    assert_eq!(state.compaction(chat).unwrap().up_to_seq, seq(4));
    assert_eq!(state.messages.len(), 2);

    // The same events in one overlay batch materialize to the direct State.
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": message, "chat": chat, "text": "second"}),
            5,
        ),
    )
    .unwrap();
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &compacted,
    )
    .unwrap();
    assert_eq!(&overlay.materialize(), state.hot());

    let encoded = serde_json::to_vec(&base).unwrap();
    let mut replayed: ReplayState = ReplayState::from_snapshot(
        serde_json::from_slice(&encoded).unwrap(),
        ColdSnapshot::default(),
    );
    replayed
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": message, "chat": chat, "text": "second"}),
            5,
        ))
        .unwrap();
    replayed.apply(&compacted).unwrap();
    assert_eq!(replayed, state);
}

#[test]
fn a_repeated_group_reply_updates_its_thread_once_per_added_event() {
    let (mut base, owner, _bot, _chat) = vault_state();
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
    assert_eq!(direct.messages.len(), 3);
    let thread = &direct.threads_of(group)[0].thread;
    assert_eq!(
        thread.reply_count, 2,
        "every MessageAdded updates the Thread, not only the last per ID"
    );
    assert_eq!(thread.latest.as_ref().unwrap().preview, "second reply");
    assert_eq!(thread.last_activity_seq, seq(13));

    // One overlay batch and two split batches agree with the direct replay.
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    for (at, text) in replies {
        apply_event(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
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
    assert_eq!(overlay.materialize(), split);
    assert_eq!(split, direct);
    assert_eq!(split.messages.len(), 3);
    assert_eq!(split.threads_of(group)[0].thread.reply_count, 2);
}

#[test]
fn a_partial_message_scope_refuses_a_cursor_read_even_with_an_overlay_hit() {
    let chat = Id::new();
    let message = MessageView {
        id: Id::new(),
        chat,
        author: Author::User(Id::new()),
        acting: None,
        text: "hello".to_owned(),
        file: None,
        files: Vec::new(),
        card: None,
        at: neha::time::Timestamp::UNIX_EPOCH,
        seq: seq(4),
        run: None,
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        thread_id: None,
        reply_to: None,
        handoff: None,
        compacted: Some(false),
        compacted_summary: None,
        run_summary: None,

        automation: None,
        app_context: Vec::new(),
    };
    let partial = State {
        messages: HistoryCollection::preloaded([], []),
        ..State::default()
    };
    let mut overlay = OverlayState::new(&partial, ReadSet::all());
    overlay.push_message(message.clone());
    assert_eq!(
        overlay.message_at(chat, seq(4)),
        Err(HistoryError::IncompleteScope(chat)),
        "a change in the batch does not make an unloaded scope readable"
    );

    let loaded = State {
        messages: HistoryCollection::preloaded([message], []),
        ..State::default()
    };
    assert_eq!(
        loaded.message_at(chat, seq(4)),
        Err(HistoryError::IncompleteScope(chat)),
        "a present entity in a partial collection still needs its scope"
    );
}

#[test]
fn positional_serde_restores_every_cursor() {
    let (mut state, owner, _bot, chat) = vault_state();
    let message = Id::new();
    add_message(&mut state, owner, message, chat, "first", 4);
    add_message(&mut state, owner, message, chat, "second", 5);

    let legacy = serde_json::to_vec(&state.messages.iter().cloned().collect::<Vec<_>>()).unwrap();
    let encoded = serde_json::to_vec(&state.messages).unwrap();
    assert_eq!(encoded, legacy, "history serializes as a flat vector");
    let restored: HistoryCollection<MessageView> = serde_json::from_slice(&legacy).unwrap();
    assert_eq!(restored, state.messages);
    assert_eq!(restored.len(), 2);
    assert_eq!(restored.get_first(message, chat).unwrap().seq, seq(4));

    let encoded_state = serde_json::to_vec(&state).unwrap();
    let decoded: State = serde_json::from_slice(&encoded_state).unwrap();
    assert_eq!(decoded, state);
    assert_eq!(decoded.messages.len(), 2);
    assert_eq!(
        decoded.message_at(chat, seq(5)).unwrap().unwrap().text,
        "second"
    );
}

#[test]
fn message_added_does_not_iterate_the_base_history() {
    let (mut state, owner, _bot, chat) = vault_state();
    let first = Id::new();
    add_message(&mut state, owner, first, chat, "first", 4);
    let template = state.messages.iter().next().unwrap().clone();
    state.messages = HistoryCollection::from_complete((0..1_000_i64).map(|index| {
        let mut view = template.clone();
        view.id = Id::from_deterministic(7, &[&(index as u64).to_be_bytes()]);
        view.seq = seq(4 + index);
        view
    }));
    let added = Id::new();
    let mut overlay = OverlayState::new(&state, ReadSet::all());
    probes::reset();
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": added, "chat": chat, "text": "new"}),
            200_004,
        ),
    )
    .unwrap();
    assert_eq!(probes::history_base_iterations(), 0);
    let delta = overlay.into_delta();
    assert_eq!(delta.messages.changes.len(), 1);
    assert_eq!(delta.messages.projection.len(), 1);

    let mut patched = state.clone();
    delta.apply_to(&mut patched);
    assert_eq!(patched.messages.len(), 1_001);
    assert_eq!(
        patched.messages.get_first(added, chat).unwrap().seq,
        seq(200_004)
    );
}

#[test]
fn a_message_scope_cascade_removes_every_cursor_of_one_id() {
    let (mut state, owner, _bot, chat) = vault_state();
    let message = Id::new();
    add_message(&mut state, owner, message, chat, "first", 4);
    add_message(&mut state, owner, message, chat, "second", 5);
    let mut overlay = OverlayState::new(&state, ReadSet::all());
    overlay
        .remove_messages_in_chats(&HashSet::from([chat]), seq(6))
        .unwrap();
    let delta = overlay.clone().into_delta();
    assert_eq!(delta.messages.changes.len(), 2);
    assert_eq!(delta.messages.projection.len(), 1);
    let materialized = overlay.materialize();
    assert!(materialized.messages.is_empty());
    assert_eq!(state.messages.len(), 2);
}
