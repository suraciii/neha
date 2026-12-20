//! Memory projection and write tests.

use super::*;
use neha::memory::MemoryScope;

/// A ReplayState over the Hot fixture, with a complete cold projection.
fn replay_bot_state(seq: i64) -> (ReplayState, Id, Id, Id) {
    bot_state(seq)
}

#[test]
fn a_memory_entry_projects_and_a_write_supersedes_what_it_replaces() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let rule = Id::new();
    let note = Id::new();
    // The owner's words gave a rule; the Bot wrote a note acting for the
    // owner. The note replaces the rule.
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                rule,
                bot,
                "rule",
                "owner",
                None,
                owner,
                false,
                owner,
                "Keep the deploy notes current.",
                &[],
            ),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                note,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "The deploy lives in eng/deploy.md.",
                &[rule],
            ),
            5,
        ))
        .unwrap();

    let memories = state.memories_of(bot);
    assert_eq!(memories.len(), 2);
    assert!(
        memories[0].superseded,
        "the replaced rule no longer applies"
    );
    assert_eq!(memories[0].superseded_by, Some(note));
    assert!(memories[1].superseded_by.is_none());
    assert_eq!(
        state.active_memories_of(bot).len(),
        1,
        "a replaced entry applies to nothing"
    );
    assert_eq!(
        state.memory_used_in(bot, MemoryScope::Owner, None, MemoryKind::Note),
        "The deploy lives in eng/deploy.md.".len()
    );
    assert_eq!(
        state.memory_used_in(bot, MemoryScope::Owner, None, MemoryKind::Rule),
        0
    );
}

#[test]
fn a_memory_entry_removal_leaves_no_entry_behind() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let memory = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                memory,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "note",
                &[],
            ),
            4,
        ))
        .unwrap();
    // The owner removes any entry; the removal event is the owner's.
    state
        .apply(&acted_event(
            EventKind::MemoryRemoved,
            Author::User(owner),
            owner,
            serde_json::json!({"memory": memory}),
            5,
        ))
        .unwrap();

    assert!(state.cold().memories_iter().next().is_none());
    assert!(state.active_memories_of(bot).is_empty());
}

#[test]
fn memory_used_counts_unicode_characters_not_utf8_bytes() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let text = "记".repeat(4000);
    assert_eq!(text.len(), 12_000, "the text is 12,000 UTF-8 bytes");
    let memory = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                memory,
                bot,
                "rule",
                "owner",
                None,
                owner,
                false,
                owner,
                &text,
                &[],
            ),
            4,
        ))
        .unwrap();
    assert_eq!(
        state.memory_used_in(bot, MemoryScope::Owner, None, MemoryKind::Rule),
        4000,
        "the budget counts characters, not their UTF-8 bytes"
    );
}

#[test]
fn a_memory_write_replaces_only_entries_the_acting_user_can_remove() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let alice = Id::new();
    let bob = Id::new();
    // The Bot is shared, so another User may hold a Chat with it.
    state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
    // A User's rule in that User's Chat; Bob acts for nobody.
    let chat = Id::new();
    let rule = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(alice),
            serde_json::json!({"chat": chat, "owner": alice, "bot": bot}),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            alice,
            memory_added(
                rule,
                bot,
                "rule",
                "user",
                Some(chat),
                alice,
                false,
                alice,
                "Alice's rule",
                &[],
            ),
            5,
        ))
        .unwrap();

    // Bob does not write in Alice's Chat; the owner replaces Alice's rule
    // with an owner entry. A refused write leaves the projection as it
    // was.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                bob,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(chat),
                    bot,
                    true,
                    bob,
                    "replacement",
                    &[rule]
                ),
                6,
            ))
            .is_err()
    );
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                Id::new(),
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "replacement",
                &[rule],
            ),
            7,
        ))
        .unwrap();
    assert!(
        state
            .cold()
            .memories_iter()
            .any(|entry| entry.memory == rule && entry.superseded),
        "the owner's write replaced the rule"
    );
}

#[test]
fn a_memory_answer_projects_and_reads_by_its_call() {
    let (mut state, owner, bot, chat) = replay_bot_state(1);
    let run = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            4,
        ))
        .unwrap();
    // The Bot records the answer of its second step's first call.
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "call": "call-1",
                "answer": "{\"removed\": []}",
            }),
            5,
        ))
        .unwrap();

    assert_eq!(
        state.memory_answer(run, 2, "call-1"),
        Some("{\"removed\": []}")
    );
    assert_eq!(state.memory_answer(run, 2, "call-2"), None);
    assert_eq!(state.memory_answer(run, 1, "call-1"), None);

    // The run's Bot writes the answer, for the User the run acts for.
    let other = Id::new();
    let answer = |author: Author, acting: Id| {
        acted_event(
            EventKind::MemoryAnswered,
            author,
            acting,
            serde_json::json!({
                "run": run,
                "step": 3,
                "call": "call-3",
                "answer": "{}",
            }),
            6,
        )
    };
    assert!(state.apply(&answer(Author::User(owner), owner)).is_err());
    assert!(state.apply(&answer(Author::Bot(other), other)).is_err());
    assert!(state.apply(&answer(Author::Bot(bot), other)).is_err());
    // A duplicated answer is refused: one call answers once.
    assert!(state.apply(&answer(Author::Bot(bot), owner)).is_ok());
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "call": "call-3",
                    "answer": "{}",
                }),
                7,
            ))
            .is_err()
    );
}

#[test]
fn a_memory_entry_scope_follows_the_conversation() {
    let (mut state, owner, bot, chat) = replay_bot_state(1);
    // The Bot is shared, so another User's Chat may exist.
    state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
    // The owner writes owner entries; another User's entry lives in that
    // User's own Chat with the Bot.
    let note = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    note,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "owner's note",
                    &[],
                ),
                4,
            ))
            .is_ok()
    );

    let alice = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(chat),
                    bot,
                    true,
                    alice,
                    "not Alice's Chat",
                    &[],
                ),
                5,
            ))
            .is_err(),
        "the owner's Chat is not the acting User's Chat"
    );

    let alice_chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(alice),
            serde_json::json!({"chat": alice_chat, "owner": alice, "bot": bot}),
            6,
        ))
        .unwrap();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(alice_chat),
                    bot,
                    true,
                    alice,
                    "Alice's note",
                    &[],
                ),
                7,
            ))
            .is_ok()
    );
    // The owner does not write a user entry in Alice's Chat.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(alice_chat),
                    bot,
                    true,
                    owner,
                    "owner's user entry",
                    &[],
                ),
                8,
            ))
            .is_err()
    );
    // A non-owner never writes an owner entry.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    alice,
                    "Alice's owner entry",
                    &[],
                ),
                9,
            ))
            .is_err()
    );
}

#[test]
fn a_bot_removes_its_notes_but_never_a_rule() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let rule = Id::new();
    let note = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                rule,
                bot,
                "rule",
                "owner",
                None,
                owner,
                false,
                owner,
                "rule",
                &[],
            ),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                note,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "note",
                &[],
            ),
            5,
        ))
        .unwrap();

    // A Bot's removal of a rule is refused, even for its owner.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::Bot(bot),
                owner,
                serde_json::json!({"memory": rule}),
                6,
            ))
            .is_err()
    );
    // The Bot removes its own note for the User it acts for.
    state
        .apply(&acted_event(
            EventKind::MemoryRemoved,
            Author::Bot(bot),
            owner,
            serde_json::json!({"memory": note}),
            7,
        ))
        .unwrap();
    assert!(
        state
            .cold()
            .memories_iter()
            .all(|entry| entry.memory != note)
    );
}

#[test]
fn a_memory_removal_belongs_to_a_user_who_may_clear_it() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let memory = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                memory,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "owner's note",
                &[],
            ),
            4,
        ))
        .unwrap();

    let stranger = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::User(stranger),
                stranger,
                serde_json::json!({"memory": memory}),
                5,
            ))
            .is_err(),
        "a stranger never removes another User's note"
    );
    state
        .apply(&acted_event(
            EventKind::MemoryRemoved,
            Author::User(owner),
            owner,
            serde_json::json!({"memory": memory}),
            6,
        ))
        .unwrap();
    assert!(state.cold().memories_iter().next().is_none());
}

#[test]
fn a_replaced_memory_entry_cannot_be_removed() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    let first = Id::new();
    let second = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                first,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "first",
                &[],
            ),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                second,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "second",
                &[first],
            ),
            5,
        ))
        .unwrap();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"memory": first}),
                6,
            ))
            .is_err(),
        "an entry that no longer applies cannot be removed"
    );
}

/// Adds the Space Owner, who is the first User to join.
fn a_space_owner(state: &mut ReplayState, id: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(id),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            seq,
        ))
        .unwrap();
}

/// Adds a Group owned by `owner`.
fn a_group(state: &mut ReplayState, owner: Id, seq: i64) -> Id {
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Group"}),
            seq,
        ))
        .unwrap();
    group
}

#[test]
fn a_group_memory_entry_names_an_existing_group() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    a_space_owner(&mut state, owner, 4);
    let missing = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "group",
                    Some(missing),
                    bot,
                    true,
                    owner,
                    "no such Group",
                    &[],
                ),
                5,
            ))
            .is_err(),
        "a Group entry names an existing Group"
    );

    let group = a_group(&mut state, owner, 5);
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                Id::new(),
                bot,
                "note",
                "group",
                Some(group),
                bot,
                true,
                owner,
                "a Group fact",
                &[],
            ),
            6,
        ))
        .unwrap();
    assert_eq!(state.active_memories_of(bot).len(), 1);
}

#[test]
fn deleting_a_group_hides_its_memory_and_keeps_its_removal_replayable() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    a_space_owner(&mut state, owner, 4);
    let group = a_group(&mut state, owner, 5);
    let memory = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                memory,
                bot,
                "note",
                "group",
                Some(group),
                bot,
                true,
                owner,
                "a Group fact",
                &[],
            ),
            6,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
            7,
        ))
        .unwrap();
    assert!(
        state.active_memories_of(bot).is_empty(),
        "a deleted Group's memory applies to nothing"
    );
    assert_eq!(
        state.memory_used_in(bot, MemoryScope::Group, Some(group), MemoryKind::Note),
        0
    );
    // The entry stays in the record, so a later removal the old UI could have
    // written still replays instead of corrupting the projection.
    state
        .apply(&event(
            EventKind::MemoryRemoved,
            Author::User(owner),
            serde_json::json!({"memory": memory}),
            8,
        ))
        .unwrap();
    assert!(
        state
            .cold()
            .memories_iter()
            .all(|entry| entry.memory != memory)
    );
}

#[test]
fn an_orphaned_entry_still_replays_a_replacement() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    a_space_owner(&mut state, owner, 4);
    let group = a_group(&mut state, owner, 5);
    let orphan = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                orphan,
                bot,
                "note",
                "group",
                Some(group),
                bot,
                true,
                owner,
                "a Group fact",
                &[],
            ),
            6,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
            7,
        ))
        .unwrap();
    let replacement = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                replacement,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "a survivor",
                &[orphan],
            ),
            8,
        ))
        .unwrap();
    assert_eq!(state.active_memories_of(bot).len(), 1);
    assert!(
        state
            .active_memories_of(bot)
            .iter()
            .any(|entry| entry.memory == replacement)
    );
}

#[test]
fn removing_a_user_hides_their_private_memory_and_keeps_group_memory() {
    let (mut state, owner, bot, _chat) = replay_bot_state(1);
    a_space_owner(&mut state, owner, 4);
    let member = Id::new();
    a_user(&mut state, member, 5);
    // The Bot is shared, so the member's own Chat may exist.
    state.bots.get_mut(&bot).unwrap().access = BotAccess::Everyone;
    let member_chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            serde_json::json!({"chat": member_chat, "owner": member, "bot": bot}),
            6,
        ))
        .unwrap();
    let private = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            member,
            memory_added(
                private,
                bot,
                "note",
                "user",
                Some(member_chat),
                bot,
                true,
                member,
                "private fact",
                &[],
            ),
            7,
        ))
        .unwrap();
    let group = a_group(&mut state, owner, 8);
    let group_note = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            member,
            memory_added(
                group_note,
                bot,
                "note",
                "group",
                Some(group),
                bot,
                true,
                member,
                "a Group fact",
                &[],
            ),
            9,
        ))
        .unwrap();

    state
        .apply(&event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            10,
        ))
        .unwrap();
    assert!(
        !state
            .active_memories_of(bot)
            .iter()
            .any(|entry| entry.memory == private),
        "the User's private Chat memory applies to nothing"
    );
    assert!(
        state
            .cold()
            .memories_iter()
            .any(|entry| entry.memory == group_note),
        "the Group keeps the note the Bot wrote for them"
    );
    // The hidden private entry still accepts the removal a command recorded.
    state
        .apply(&event(
            EventKind::MemoryRemoved,
            Author::User(owner),
            serde_json::json!({"memory": private}),
            11,
        ))
        .unwrap();
}
