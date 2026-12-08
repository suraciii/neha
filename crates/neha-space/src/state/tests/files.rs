//! File and message attachment tests.

use super::*;
use crate::commit::CommitPlan;
use crate::projection::ProjectionMutation;
use crate::state::{StateAccess, WakeupState};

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
        direct.files.get(&file).unwrap().seq,
        Seq::from_i64(5).unwrap()
    );

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    apply_event(&mut overlay, &first).unwrap();
    apply_event(&mut overlay, &duplicate).unwrap();
    assert_eq!(overlay.materialize().files, direct.files);
    assert_eq!(overlay.clone().into_delta().files.changes.len(), 1);

    let wakeup = WakeupState::from_state(&base).unwrap();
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
    let restored = decoded.files.get(&file).unwrap();
    assert_eq!(restored.name, "last.csv");
    assert_eq!(restored.seq, Seq::from_i64(5).unwrap());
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

    let loaded = OverlayState::new(&state, ReadSet::default().with_file(file));
    assert!(matches!(loaded.file_of(chat, file), Lookup::Loaded(_)));
    assert!(matches!(loaded.file_of(Id::new(), file), Lookup::Absent));
}
