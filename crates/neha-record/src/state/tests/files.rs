//! File and message attachment tests.

use super::*;
use crate::commit::CommitPlan;
use crate::projection::ProjectionMutation;
use crate::state::{StateAccess, WakeupState};
use crate::store::read::HistorySnapshot;

#[test]
fn a_file_belongs_to_an_existing_chat() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (chat, file) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, Id::new(), chat, Id::new());
    state
        .apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, chat),
            4,
        ))
        .unwrap();

    let files = state.files_of(chat, None);
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].id, files[0].author, files[0].acting),
        (file, user, None)
    );
    assert_eq!(state.file_of(chat, file).unwrap().name, "report.csv");
    assert_eq!(state.owned_file(file, owner).unwrap().id, file);
    assert!(state.owned_file(file, Id::new()).is_none());

    let orphan = event(
        EventKind::FileAdded,
        user,
        file_added(Id::new(), Id::new()),
        5,
    );
    assert!(state.apply(&orphan).is_err());
    assert_eq!(state.files_of(chat, None).len(), 1);
}

#[test]
fn a_message_file_belongs_to_the_message_chat() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (first, second) = (Id::new(), Id::new());
    let file = Id::new();
    let mut state = State::default();
    let first_bot = a_bot(&mut state, owner, 10);
    let second_bot = a_bot(&mut state, owner, 20);
    for (seq, chat, bot) in [(1, first, first_bot), (2, second, second_bot)] {
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                chat_created(chat, owner, bot),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, first),
            3,
        ))
        .unwrap();

    let carried = |chat, file| {
        event(
            EventKind::MessageAdded,
            user,
            message_added(chat, "", Some(file)),
            4,
        )
    };
    assert!(state.apply(&carried(second, file)).is_err());
    assert!(state.apply(&carried(first, Id::new())).is_err());
    state.apply(&carried(first, file)).unwrap();

    assert_eq!(state.messages_of(first, None)[0].file, Some(file));
}

#[test]
fn a_message_renders_every_file_it_carries_in_order() {
    let (mut state, owner, _bot, chat) = vault_state();
    let user = Author::User(owner);
    let (first, second, stray) = (Id::new(), Id::new(), Id::new());
    for (seq, file, name) in [(30, first, "first.txt"), (31, second, "second.txt")] {
        let mut data = file_added(file, chat);
        data["name"] = serde_json::json!(name);
        state
            .apply(&event(EventKind::FileAdded, user, data, seq))
            .unwrap();
    }
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            user,
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "look",
                "file": first,
                "files": [first, second],
            }),
            32,
        ))
        .unwrap();
    let view = state.message(message, chat).unwrap();
    assert_eq!(view.file, Some(first), "the legacy field is the first File");
    assert_eq!(view.files, vec![first, second]);
    assert_eq!(
        state.model_text(view),
        format!(
            "look\n\n[File id={first} name=\"first.txt\" type=text/csv size=7]\n\
             [File id={second} name=\"second.txt\" type=text/csv size=7]"
        )
    );

    // Every listed File must belong to the Message's Conversation.
    let refused = state.apply(&event(
        EventKind::MessageAdded,
        user,
        serde_json::json!({
            "message": Id::new(),
            "chat": chat,
            "text": "stray",
            "file": first,
            "files": [first, stray],
        }),
        33,
    ));
    assert!(refused.is_err());
}

#[test]
fn a_card_file_belongs_to_the_message_chat() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (first, second) = (Id::new(), Id::new());
    let file = Id::new();
    let mut state = State::default();
    let first_bot = a_bot(&mut state, owner, 10);
    let second_bot = a_bot(&mut state, owner, 20);
    for (seq, chat, bot) in [(1, first, first_bot), (2, second, second_bot)] {
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                chat_created(chat, owner, bot),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, first),
            3,
        ))
        .unwrap();
    let carded = |seq, chat, card: serde_json::Value| {
        event(
            EventKind::MessageAdded,
            user,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "",
                "card": card,
            }),
            seq,
        )
    };
    let app = |file: Id| serde_json::json!({"kind": "app", "file": file});

    // The File a Card shows belongs to the Chat the Message is in.
    assert!(state.apply(&carded(4, second, app(file))).is_err());
    assert!(state.apply(&carded(4, first, app(Id::new()))).is_err());
    // A kind this build does not know replays with its fields as they
    // were: the projection renders nothing for it, and a client shows a
    // placeholder.
    let future = serde_json::json!({
        "kind": "future",
        "file": file,
        "input": {"query": "hi"},
        "result": [1, 2],
        "csp": "default-src 'none'",
    });
    state.apply(&carded(4, first, future)).unwrap();
    state.apply(&carded(5, first, app(file))).unwrap();

    let messages = state.messages_of(first, None);
    assert_eq!(messages.len(), 2);
    let future = messages[0].card.as_ref().unwrap();
    assert_eq!(future.kind, "future");
    assert_eq!(future.file, Some(file));
    assert_eq!(future.input, Some(serde_json::json!({"query": "hi"})));
    assert_eq!(future.result, Some(serde_json::json!([1, 2])));
    assert_eq!(future.csp.as_deref(), Some("default-src 'none'"));
    assert_eq!(messages[1].card.as_ref().unwrap().kind, "app");
    assert_eq!(messages[1].card.as_ref().unwrap().file, Some(file));
}

#[test]
fn a_file_message_names_the_file_for_the_model() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (chat, file, other) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    let bot = a_bot(&mut state, owner, 10);
    state
        .apply(&event(
            EventKind::ChatCreated,
            user,
            chat_created(chat, owner, bot),
            1,
        ))
        .unwrap();
    for (seq, file) in [(2, file), (3, other)] {
        state
            .apply(&event(
                EventKind::FileAdded,
                user,
                file_added(file, chat),
                seq,
            ))
            .unwrap();
    }
    for (seq, (text, file)) in [
        (4, ("see attached", Some(file))),
        (5, ("", Some(other))),
        (6, ("plain", None)),
    ] {
        state
            .apply(&event(
                EventKind::MessageAdded,
                user,
                message_added(chat, text, file),
                seq,
            ))
            .unwrap();
    }

    let named = format!("[File id={file} name=\"report.csv\" type=text/csv size=7]");
    assert_eq!(
        state.history(chat),
        vec![
            (user, format!("see attached\n\n{named}")),
            (
                user,
                format!("[File id={other} name=\"report.csv\" type=text/csv size=7]")
            ),
            (user, "plain".to_owned()),
        ]
    );
}

#[test]
fn a_card_only_message_is_no_model_turn() {
    let owner = Id::new();
    let user = Author::User(owner);
    let chat = Id::new();
    let mut state = State::default();
    let bot_id = a_bot(&mut state, owner, 10);
    let bot = Author::Bot(bot_id);
    state
        .apply(&event(
            EventKind::ChatCreated,
            user,
            chat_created(chat, owner, bot_id),
            1,
        ))
        .unwrap();
    let carded = |seq, text: &str| {
        event(
            EventKind::MessageAdded,
            bot,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": text,
                "card": {"kind": "future"},
            }),
            seq,
        )
    };
    // The Bot's Card Message is presentation: it would be an empty turn.
    state.apply(&carded(2, "")).unwrap();
    // A Message with text beside its Card is a turn like any other.
    state.apply(&carded(3, "here it is")).unwrap();

    assert_eq!(
        state.history(chat),
        vec![(bot, "here it is".to_owned())],
        "a Card-only Message is no turn the Model reads"
    );
    assert_eq!(
        state.history_between(chat, Seq::ZERO, Seq::from_i64(2).unwrap()),
        Vec::new(),
        "a resumed run's history leaves the Card-only Message out too"
    );
}

#[test]
fn duplicate_file_added_is_last_wins_and_projects_once() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (chat, file) = (Id::new(), Id::new());
    let mut base = State::default();
    bot_chat(&mut base, owner, Id::new(), chat, Id::new());
    let first = event(EventKind::FileAdded, user, file_added(file, chat), 4);
    let duplicate = event(EventKind::FileAdded, user, file_added(file, chat), 5);

    let mut direct = base.clone();
    direct.apply(&first).unwrap();
    direct.apply(&duplicate).unwrap();
    assert_eq!(direct.files.len(), 1);
    assert_eq!(
        direct.files.get_keyed(&(file, chat)).unwrap().seq,
        Seq::from_i64(5).unwrap()
    );

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &first,
    )
    .unwrap();
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &duplicate,
    )
    .unwrap();
    assert_eq!(overlay.materialize().files, direct.files);
    assert_eq!(overlay.clone().into_delta().files.changes.len(), 1);

    let wakeup = WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
    let plan = CommitPlan::build(
        &base,
        Seq::from_i64(3).unwrap(),
        vec![first, duplicate],
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    assert_eq!(
        plan.projection_mutations()
            .iter()
            .filter(|mutation| matches!(mutation, ProjectionMutation::FileUpsert(_)))
            .count(),
        1
    );
    let mut applied = base.clone();
    let mut applied_wakeup = wakeup;
    plan.apply(Seq::from_i64(3).unwrap(), &mut applied, &mut applied_wakeup)
        .unwrap();
    assert_eq!(applied.files, direct.files);
}

#[test]
fn a_legacy_state_snapshot_with_a_duplicate_file_id_loads_the_last_value() {
    let owner = Id::new();
    let (chat, file) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, Id::new(), chat, Id::new());
    state
        .apply(&event(
            EventKind::FileAdded,
            Author::User(owner),
            file_added(file, chat),
            4,
        ))
        .unwrap();

    let mut snapshot = serde_json::to_value(&state).unwrap();
    let files = snapshot["files"].as_array_mut().unwrap();
    let mut last = files[0].clone();
    last["name"] = serde_json::json!("last.csv");
    last["seq"] = serde_json::json!(Seq::from_i64(5).unwrap());
    files.push(last);

    let decoded: State = serde_json::from_value(snapshot).unwrap();
    assert_eq!(decoded.files.len(), 1);
    let restored = decoded.files.get_keyed(&(file, chat)).unwrap();
    assert_eq!(restored.name, "last.csv");
    assert_eq!(restored.seq, Seq::from_i64(5).unwrap());
}

#[test]
fn cross_chat_file_id_reuse_coexists_and_renders_per_chat() {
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
    let planning_base = base.clone();

    let mut first_data = file_added(file, chat_a);
    first_data["name"] = serde_json::json!("A-secret.csv");
    let first = event(EventKind::FileAdded, user, first_data, 7);
    let mut duplicate_data = file_added(file, chat_b);
    duplicate_data["name"] = serde_json::json!("B-secret.csv");
    let duplicate = event(EventKind::FileAdded, user, duplicate_data, 8);
    let message_a = event(
        EventKind::MessageAdded,
        user,
        serde_json::json!({
            "message": Id::new(),
            "chat": chat_a,
            "text": "attached-a",
            "file": file,
        }),
        9,
    );
    let message_b = event(
        EventKind::MessageAdded,
        user,
        serde_json::json!({
            "message": Id::new(),
            "chat": chat_b,
            "text": "attached-b",
            "file": file,
        }),
        10,
    );

    let mut direct = planning_base.clone();
    direct.apply(&first).unwrap();
    direct.apply(&duplicate).unwrap();
    direct.apply(&message_a).unwrap();
    direct.apply(&message_b).unwrap();
    assert_eq!(direct.files.len(), 2);
    let file_a = direct.files.get_keyed(&(file, chat_a)).unwrap().clone();
    let file_b = direct.files.get_keyed(&(file, chat_b)).unwrap().clone();
    assert_eq!(file_a.name, "A-secret.csv");
    assert_eq!(file_b.name, "B-secret.csv");
    let message_a = direct.messages_of(chat_a, None)[0].clone();
    let message_b = direct.messages_of(chat_b, None)[0].clone();
    assert!(direct.model_text(&message_a).contains("A-secret.csv"));
    assert!(!direct.model_text(&message_a).contains("B-secret.csv"));
    assert!(direct.model_text(&message_b).contains("B-secret.csv"));
    assert!(!direct.model_text(&message_b).contains("A-secret.csv"));

    let mut overlay = OverlayState::new(&planning_base, ReadSet::all());
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &first,
    )
    .unwrap();
    apply_event(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &duplicate,
    )
    .unwrap();
    assert_eq!(overlay.materialize().files, direct.files);

    let wakeup =
        WakeupState::from_state(&planning_base, &crate::state::ColdStore::complete()).unwrap();
    let plan = CommitPlan::build(
        &planning_base,
        Seq::from_i64(6).unwrap(),
        vec![first, duplicate],
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let file_rows = plan
        .projection_mutations()
        .iter()
        .filter_map(|mutation| match mutation {
            ProjectionMutation::FileUpsert(row) => Some(row),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(file_rows.len(), 1);
    assert_eq!(file_rows[0].chat_id, chat_b.to_string());
    assert_eq!(file_rows[0].name, "B-secret.csv");

    let delete_a = event(
        EventKind::BotDeleted,
        user,
        serde_json::json!({"bot": bot_a, "deleted_by": owner, "groups": []}),
        11,
    );
    let delete_plan = CommitPlan::build(
        &direct,
        Seq::from_i64(10).unwrap(),
        vec![delete_a],
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let file_mutations = delete_plan
        .projection_mutations()
        .iter()
        .filter(|mutation| {
            matches!(
                mutation,
                ProjectionMutation::FileUpsert(_) | ProjectionMutation::FileDelete(_)
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(file_mutations.len(), 1);
    assert!(matches!(
        file_mutations[0],
        ProjectionMutation::FileDelete(id) if *id == file
    ));

    // Even a manually corrupted relationship must not render another Chat's File.
    direct.files.remove(&(file, chat_a));
    assert_eq!(direct.model_text(&message_a), "attached-a");
    assert_eq!(
        direct.message_text(chat_a, "attached-a", &[file]),
        "attached-a"
    );
    assert!(direct.file_of(chat_a, file).is_none());
    assert!(direct.file_of(chat_b, file).is_some());

    let snapshot = HistorySnapshot {
        run: Id::new(),
        chat: chat_a,
        group: false,
        bot: Id::new(),
        acting: owner,
        cutoff: Seq::ZERO,
        messages: vec![message_a.clone(), message_b.clone()],
        files: std::collections::HashMap::from([
            ((file, chat_a), file_a.clone()),
            ((file, chat_b), file_b.clone()),
        ]),
        compactions: Vec::new(),
        runs: std::collections::HashMap::new(),
        consumed_messages: Vec::new(),
    };
    assert!(
        snapshot
            .model_text(&snapshot.messages[0])
            .contains("A-secret.csv")
    );
    assert!(
        snapshot
            .model_text(&snapshot.messages[1])
            .contains("B-secret.csv")
    );
}

#[test]
fn a_legacy_cross_chat_duplicate_snapshot_keeps_both_file_owners() {
    let owner = Id::new();
    let chat_a = Id::new();
    let chat_b = Id::new();
    let file = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, Id::new(), chat_a, Id::new());
    let bot_b = a_bot(&mut state, owner, 4);
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            chat_created(chat_b, owner, bot_b),
            6,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::FileAdded,
            Author::User(owner),
            file_added(file, chat_a),
            7,
        ))
        .unwrap();

    let mut snapshot = serde_json::to_value(&state).unwrap();
    let files = snapshot["files"].as_array_mut().unwrap();
    let mut foreign = files[0].clone();
    foreign["chat"] = serde_json::json!(chat_b);
    foreign["name"] = serde_json::json!("B-secret.csv");
    files.push(foreign);

    let decoded: State = serde_json::from_value(snapshot).unwrap();
    assert_eq!(decoded.files.len(), 2);
    assert_eq!(
        decoded.files.get_keyed(&(file, chat_a)).unwrap().name,
        "report.csv"
    );
    assert_eq!(
        decoded.files.get_keyed(&(file, chat_b)).unwrap().name,
        "B-secret.csv"
    );
}

#[test]
fn card_file_validation_uses_the_chat_scoped_composite_key() {
    let owner = Id::new();
    let user = Author::User(owner);
    let chat_a = Id::new();
    let chat_b = Id::new();
    let file = Id::new();
    let mut base = State::default();
    bot_chat(&mut base, owner, Id::new(), chat_a, Id::new());
    let bot_b = a_bot(&mut base, owner, 4);
    base.apply(&event(
        EventKind::ChatCreated,
        user,
        chat_created(chat_b, owner, bot_b),
        6,
    ))
    .unwrap();
    for (seq, chat) in [(7, chat_a), (8, chat_b)] {
        base.apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, chat),
            seq,
        ))
        .unwrap();
    }
    let card = |chat, seq| {
        event(
            EventKind::MessageAdded,
            user,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "",
                "card": {"kind": "app", "file": file},
            }),
            seq,
        )
    };
    base.apply(&card(chat_a, 9)).unwrap();
    base.apply(&card(chat_b, 10)).unwrap();

    let encoded = serde_json::to_vec(&base).unwrap();
    let mut restored: State = serde_json::from_slice(&encoded).unwrap();
    restored.apply(&card(chat_a, 11)).unwrap();
    restored.apply(&card(chat_b, 12)).unwrap();
    assert_eq!(restored.messages_of(chat_a, None).len(), 2);
    assert_eq!(restored.messages_of(chat_b, None).len(), 2);

    restored.files.remove(&(file, chat_a));
    assert!(restored.apply(&card(chat_a, 13)).is_err());
    restored.apply(&card(chat_b, 14)).unwrap();
    assert_eq!(restored.messages_of(chat_b, None).len(), 3);
}

#[test]
fn file_point_lookup_preserves_not_loaded() {
    let owner = Id::new();
    let (chat, file) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, Id::new(), chat, Id::new());
    state
        .apply(&event(
            EventKind::FileAdded,
            Author::User(owner),
            file_added(file, chat),
            4,
        ))
        .unwrap();

    let unloaded = OverlayState::new(&state, ReadSet::default());
    assert!(matches!(unloaded.file_of(chat, file), Lookup::NotLoaded(_)));

    let loaded = OverlayState::new(&state, ReadSet::default().with_file(file, chat));
    assert!(matches!(loaded.file_of(chat, file), Lookup::Loaded(_)));
    let other_chat = Id::new();
    assert!(matches!(
        loaded.file_of(other_chat, file),
        Lookup::NotLoaded(_)
    ));
    let loaded_both = OverlayState::new(
        &state,
        ReadSet::default()
            .with_file(file, chat)
            .with_file(file, other_chat),
    );
    assert!(matches!(
        loaded_both.file_of(other_chat, file),
        Lookup::Absent
    ));
}
