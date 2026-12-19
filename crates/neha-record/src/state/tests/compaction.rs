//! Compaction and thread-boundary replay tests.

use super::*;

#[test]
fn a_compaction_marks_the_message_its_span_ends_at() {
    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, (author, text)) in [
        (4, (Author::User(owner), "first")),
        (5, (Author::Bot(bot), "second")),
        (6, (Author::User(owner), "third")),
    ] {
        state
            .apply(&acted_event(
                EventKind::MessageAdded,
                author,
                owner,
                message_added(chat, text, None),
                seq,
            ))
            .unwrap();
    }
    assert!(state.compaction(chat).is_none());
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            owner,
            compaction(chat, bot, 5, "the first two"),
            7,
        ))
        .unwrap();

    let messages = state.messages_of(chat, None);
    assert_eq!(messages.len(), 3, "the record keeps every Message");
    assert_eq!(
        messages
            .iter()
            .map(|message| message.compacted)
            .collect::<Vec<_>>(),
        [Some(false), Some(true), Some(false)],
        "the boundary Message is the one the summary ends at"
    );
    assert_eq!(
        messages
            .iter()
            .map(|message| message.compacted_summary.as_deref())
            .collect::<Vec<_>>(),
        [None, Some("the first two"), None],
        "only the boundary Message carries the summary"
    );
    assert_eq!(
        state.compaction(chat).unwrap().up_to_seq,
        Seq::from_i64(5).unwrap()
    );

    // A later compaction advances the boundary; the earlier one stays in
    // the record but no longer marks a Message.
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            owner,
            compaction(chat, bot, 6, "the first three"),
            8,
        ))
        .unwrap();
    assert_eq!(
        state.compaction(chat).unwrap().up_to_seq,
        Seq::from_i64(6).unwrap()
    );
    assert_eq!(
        state
            .messages_of(chat, None)
            .iter()
            .map(|message| message.compacted)
            .collect::<Vec<_>>(),
        [Some(false), Some(false), Some(true)]
    );
    assert_eq!(
        state
            .messages_of(chat, None)
            .iter()
            .map(|message| message.compacted_summary.as_deref())
            .collect::<Vec<_>>(),
        [None, None, Some("the first three")],
        "a later boundary moves the summary with it"
    );

    // A replay of the same events projects the same state.
    let mut replayed = ReplayState::default();
    bot_chat(&mut replayed, owner, bot, chat, computer);
    for (seq, (author, text)) in [
        (4, (Author::User(owner), "first")),
        (5, (Author::Bot(bot), "second")),
        (6, (Author::User(owner), "third")),
    ] {
        replayed
            .apply(&acted_event(
                EventKind::MessageAdded,
                author,
                owner,
                message_added(chat, text, None),
                seq,
            ))
            .unwrap();
    }
    for (seq, up_to_seq, summary) in [(7, 5, "the first two"), (8, 6, "the first three")] {
        replayed
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                owner,
                compaction(chat, bot, up_to_seq, summary),
                seq,
            ))
            .unwrap();
    }
    assert_eq!(
        replayed
            .messages_of(chat, None)
            .iter()
            .map(|message| (message.seq, message.compacted))
            .collect::<Vec<_>>(),
        state
            .messages_of(chat, None)
            .iter()
            .map(|message| (message.seq, message.compacted))
            .collect::<Vec<_>>()
    );
    assert_eq!(replayed.compaction(chat), state.compaction(chat));
}

#[test]
fn a_compaction_must_advance_the_chat_boundary() {
    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, text) in [(4, "first"), (5, "second")] {
        state
            .apply(&acted_event(
                EventKind::MessageAdded,
                Author::User(owner),
                owner,
                message_added(chat, text, None),
                seq,
            ))
            .unwrap();
    }
    let applied = |state: &mut ReplayState, data: serde_json::Value| {
        state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                owner,
                data,
                6,
            ))
            .is_ok()
    };

    // The Chat must exist, name its own Bot, and end at one of its
    // Messages.
    assert!(!applied(&mut state, compaction(chat, Id::new(), 5, "x")));
    assert!(!applied(&mut state, compaction(chat, bot, 99, "x")));
    assert!(!applied(&mut state, compaction(Id::new(), bot, 5, "x")));
    // The Bot's own author and the Chat's owner acting for it are what
    // make a compaction: a User, or another acting User, writes none.
    assert!(
        !state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::User(owner),
                owner,
                compaction(chat, bot, 5, "x"),
                6,
            ))
            .is_ok()
    );
    assert!(
        !state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                Id::new(),
                compaction(chat, bot, 5, "x"),
                6,
            ))
            .is_ok()
    );
    assert!(applied(&mut state, compaction(chat, bot, 5, "x")));
    // A boundary only moves forward.
    assert!(!applied(&mut state, compaction(chat, bot, 5, "again")));
    assert!(!applied(&mut state, compaction(chat, bot, 4, "back")));
}

#[test]
fn a_group_compaction_belongs_to_its_thread() {
    let owner = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
            5,
        ))
        .unwrap();
    let root = Id::new();
    let reply = Id::new();
    for (id, text, reply_to, seq) in [(root, "root", None, 6), (reply, "reply", Some(root), 7)] {
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": id,
                    "chat": group,
                    "text": text,
                    "reply_to": reply_to,
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "chat": group,
                "thread": root,
                "bot": bot,
                "up_to_seq": Seq::from_i64(7).unwrap(),
                "summary": "the first exchange",
            }),
            8,
        ))
        .unwrap();
    assert!(state.compaction(group).is_none());
    assert_eq!(
        state.thread_compaction(group, root, bot).unwrap().up_to_seq,
        Seq::from_i64(7).unwrap()
    );
    let other = a_bot(&mut state, owner, 9);
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": other},
                "role": "post",
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(other),
            owner,
            serde_json::json!({
                "chat": group,
                "thread": root,
                "bot": other,
                "up_to_seq": Seq::from_i64(7).unwrap(),
                "summary": "the other Bot's first exchange",
            }),
            11,
        ))
        .unwrap();
    assert_eq!(
        state
            .thread_compaction(group, root, other)
            .unwrap()
            .up_to_seq,
        Seq::from_i64(7).unwrap()
    );
    assert_eq!(
        state.thread_compaction(group, root, bot).unwrap().summary,
        "the first exchange"
    );

    // Deleting `bot` removes its Group compactions while leaving `other`'s
    // compaction for the same Group Thread intact.
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": [group]}),
            12,
        ))
        .unwrap();
    assert!(
        state.thread_compaction(group, root, bot).is_none(),
        "deleting a Bot drops its Group compactions"
    );
    assert_eq!(
        state.thread_compaction(group, root, other).unwrap().summary,
        "the other Bot's first exchange",
        "another Bot's compaction in the same Group stays"
    );
}
