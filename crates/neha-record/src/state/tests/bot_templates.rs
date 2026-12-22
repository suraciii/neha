//! Bot template link state validation and projection batch merge tests.

use super::*;
use crate::projection::{ProjectionMutation, ProjectionPlanner};
use crate::state::{ColdDelta, ColdSnapshot, StateDelta};
use neha::record::{
    BotTemplateLinkPublished, BotTemplateLinkRevoked, EventData, EventDataError, EventDraft,
};

fn timed_event(
    kind: EventKind,
    author: Author,
    data: serde_json::Value,
    seq: i64,
    at: i64,
) -> Event {
    let mut event = event(kind, author, data, seq);
    event.at = Timestamp::from_microseconds(at).unwrap();
    event
}

#[test]
fn a_bot_template_link_is_validated_against_its_owner_and_existing_bot() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    let bot = a_bot(&mut state, owner, 3);
    let digest = "ab".repeat(32);

    state
        .apply(&event(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            serde_json::json!({"bot": bot, "token_hash": digest}),
            10,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            serde_json::json!({"bot": bot, "token_hash": "cd".repeat(32)}),
            11,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotTemplateLinkRevoked,
            Author::User(owner),
            serde_json::json!({"bot": bot}),
            12,
        ))
        .unwrap();
    // A revoke for a Bot without any stored link row is idempotently accepted:
    // the State keeps nothing for links and the projection ignores it.
    state
        .apply(&event(
            EventKind::BotTemplateLinkRevoked,
            Author::User(owner),
            serde_json::json!({"bot": bot}),
            13,
        ))
        .unwrap();

    for kind in [
        EventKind::BotTemplateLinkPublished,
        EventKind::BotTemplateLinkRevoked,
    ] {
        let data = if kind == EventKind::BotTemplateLinkPublished {
            serde_json::json!({"bot": bot, "token_hash": digest})
        } else {
            serde_json::json!({"bot": bot})
        };
        let other = state
            .apply(&event(kind, Author::User(member), data.clone(), 14))
            .expect_err("a non-owner cannot manage the link");
        assert!(other.contains("only a Bot's owner"), "{kind:?}: {other}");
        let bot_authored = EventDraft::new(kind, Author::Bot(bot), data.clone());
        assert!(
            bot_authored
                .validate()
                .is_err_and(|error| matches!(error, EventDataError::Author)),
            "{kind:?}: a Bot never manages a template link"
        );
        let bot_applied = state
            .apply(&event(kind, Author::Bot(bot), data.clone(), 15))
            .expect_err("a Bot cannot manage a template link");
        assert!(
            bot_applied.contains("must be managed by a User"),
            "{kind:?}: {bot_applied}"
        );
        let missing = state
            .apply(&event(
                kind,
                Author::User(owner),
                if kind == EventKind::BotTemplateLinkPublished {
                    serde_json::json!({"bot": Id::new(), "token_hash": digest})
                } else {
                    serde_json::json!({"bot": Id::new()})
                },
                16,
            ))
            .expect_err("the Bot must exist");
        assert!(missing.contains("must exist"), "{kind:?}: {missing}");
    }

    let bad_token = EventDraft::new(
        EventKind::BotTemplateLinkPublished,
        Author::User(owner),
        serde_json::json!({"bot": bot, "token_hash": "AB".repeat(32)}),
    )
    .validate();
    assert!(
        bad_token.is_err(),
        "an uppercase token digest is refused before the reducer"
    );
    let bad_token_state = state
        .apply(&event(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            serde_json::json!({"bot": bot, "token_hash": "AB".repeat(32)}),
            17,
        ))
        .expect_err("an uppercase token digest is refused");
    assert!(bad_token_state.contains("64 lowercase hexadecimal"));
}

#[test]
fn a_bot_creation_records_starter_prompts_and_updates_keep_them() {
    let owner = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    let computer = Id::new();
    let bot = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "sharing": "shared",
            }),
            2,
        ))
        .unwrap();
    let prompts = vec![
        "Find a laptop".to_owned(),
        "Compare prices".to_owned(),
        "Plan a purchase".to_owned(),
    ];
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Cart",
                "computer": computer,
                "chat": Id::new(),
                "starter_prompts": prompts.clone(),
            }),
            3,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].starter_prompts, prompts);

    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot}),
            4,
        ))
        .unwrap_or_else(|error| panic!("a BotUpdated needs no starter prompts: {error}"));
    assert_eq!(
        state.bots[&bot].starter_prompts, prompts,
        "updates never drop a Bot's starter prompts"
    );

    let legacy = Id::new();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": legacy,
                "owner": owner,
                "name": "Legacy",
                "computer": computer,
                "chat": Id::new(),
            }),
            5,
        ))
        .unwrap();
    assert!(
        state.bots[&legacy].starter_prompts.is_empty(),
        "an old BotCreated record reads as having no starter prompts"
    );
    let old_view: crate::state::BotView = serde_json::from_value(serde_json::json!({
        "id": legacy,
        "owner": owner,
        "name": "Legacy",
        "computer": computer,
        "chat": Id::new(),
    }))
    .expect("an old Bot view decodes without starter prompts");
    assert!(old_view.starter_prompts.is_empty());
    assert!(
        serde_json::to_value(&state.bots[&legacy])
            .unwrap()
            .get("starter_prompts")
            .is_none(),
        "an empty starter prompt list is omitted from a Bot view"
    );
    assert_eq!(
        serde_json::to_value(&state.bots[&bot]).unwrap()["starter_prompts"],
        serde_json::json!(prompts),
        "a Bot view keeps its starter prompts on the wire"
    );

    for (seq, value) in [
        (6, serde_json::json!(["one", "two", "three", "four"])),
        (7, serde_json::json!(["  "])),
        (8, serde_json::json!(["same", " same "])),
        (9, serde_json::json!(["line\nbreak"])),
    ] {
        let rejected = EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": Id::new(),
                "owner": owner,
                "name": "Bad prompts",
                "computer": computer,
                "chat": Id::new(),
                "starter_prompts": value,
            }),
        )
        .validate();
        assert!(
            rejected.is_err(),
            "BotCreated validates starter prompts like a template ({seq})"
        );
    }
}

#[test]
fn bot_template_link_events_coalesce_in_record_order() {
    let owner = Id::new();
    let bot = Id::new();
    let digest = |digit: char| digit.to_string().repeat(64);
    let publish = |token: char, seq: i64, at: i64| {
        timed_event(
            EventKind::BotTemplateLinkPublished,
            Author::User(owner),
            serde_json::json!({"bot": bot, "token_hash": digest(token)}),
            seq,
            at,
        )
    };
    let revoke = |seq: i64, at: i64| {
        timed_event(
            EventKind::BotTemplateLinkRevoked,
            Author::User(owner),
            serde_json::json!({"bot": bot}),
            seq,
            at,
        )
    };
    let plan = |events: Vec<Event>| {
        ProjectionPlanner::mutations(
            &State::default(),
            &StateDelta::default(),
            &ColdSnapshot::default(),
            &ColdDelta::default(),
            &events,
            &[],
        )
        .unwrap()
        .into_iter()
        .filter(|mutation| {
            matches!(
                mutation,
                ProjectionMutation::BotTemplateLinkUpsert { .. }
                    | ProjectionMutation::BotTemplateLinkRevoke { .. }
                    | ProjectionMutation::BotTemplateLinkDelete(_)
            )
        })
        .collect::<Vec<_>>()
    };

    // A publish with no stored row starts from the event's time and keeps the
    // base publication time only while the row stays active.
    let mutations = plan(vec![publish('a', 1, 100)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: true }]
            if row.bot_id == bot.to_string()
                && row.token_hash.as_deref() == Some(digest('a').as_str())
                && row.published_at == 100
                && row.updated_at == 100
                && row.revoked_at.is_none()
                && row.seq == 1
    ));

    // A second publish in the same batch updates the token and cursor while
    // retaining the first publication time.
    let mutations = plan(vec![publish('a', 1, 100), publish('b', 2, 200)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: true }]
            if row.token_hash.as_deref() == Some(digest('b').as_str())
                && row.published_at == 100
                && row.updated_at == 200
                && row.revoked_at.is_none()
                && row.seq == 2
    ));

    // A revoke with no publish leaves the stored row's publication time alone
    // and creates no row.
    let mutations = plan(vec![revoke(1, 100)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkRevoke {
            bot: id,
            revoked_at,
            updated_at,
            seq,
        }] if *id == bot
            && revoked_at.as_microseconds() == 100
            && updated_at.as_microseconds() == 100
            && seq.as_i64() == 1
    ));

    // An enable followed by a revoke in one batch leaves a tombstone whose
    // published time is the enable's; a later revoke refreshes the tombstone.
    let mutations = plan(vec![publish('a', 1, 100), revoke(2, 200)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: true }]
            if row.token_hash.is_none()
                && row.published_at == 100
                && row.revoked_at == Some(200)
                && row.updated_at == 200
                && row.seq == 2
    ));
    let mutations = plan(vec![publish('a', 1, 100), revoke(2, 200), revoke(3, 300)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: true }]
            if row.token_hash.is_none()
                && row.published_at == 100
                && row.revoked_at == Some(300)
                && row.updated_at == 300
                && row.seq == 3
    ));

    // A revoke followed by a publish starts a fresh publication: the new
    // publish resets the time rather than preserving an older active base.
    let mutations = plan(vec![revoke(1, 100), publish('b', 2, 200)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: false }]
            if row.token_hash.as_deref() == Some(digest('b').as_str())
                && row.published_at == 200
                && row.updated_at == 200
                && row.revoked_at.is_none()
                && row.seq == 2
    ));
    let mutations = plan(vec![
        publish('a', 1, 100),
        revoke(2, 200),
        publish('b', 3, 300),
    ]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: false }]
            if row.token_hash.as_deref() == Some(digest('b').as_str())
                && row.published_at == 300
                && row.updated_at == 300
                && row.revoked_at.is_none()
                && row.seq == 3
    ));
    let mutations = plan(vec![revoke(1, 100), publish('b', 2, 200), revoke(3, 300)]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkUpsert { row, preserve_published_at: false }]
            if row.token_hash.is_none()
                && row.published_at == 200
                && row.revoked_at == Some(300)
                && row.updated_at == 300
                && row.seq == 3
    ));

    // A Bot deletion removes its link row and wins over earlier events in the
    // same batch.
    let mutations = plan(vec![
        publish('a', 1, 100),
        timed_event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            2,
            200,
        ),
    ]);
    assert!(matches!(
        mutations.as_slice(),
        [ProjectionMutation::BotTemplateLinkDelete(id)] if *id == bot
    ));

    // The event payload types still decode with their strict fields.
    assert_eq!(
        EventKind::BotTemplateLinkPublished
            .decode(&serde_json::json!({"bot": bot, "token_hash": digest('a')}))
            .unwrap(),
        EventData::BotTemplateLinkPublished(BotTemplateLinkPublished {
            bot,
            token_hash: digest('a'),
        })
    );
    assert_eq!(
        EventKind::BotTemplateLinkRevoked
            .decode(&serde_json::json!({"bot": bot}))
            .unwrap(),
        EventData::BotTemplateLinkRevoked(BotTemplateLinkRevoked { bot })
    );
}
