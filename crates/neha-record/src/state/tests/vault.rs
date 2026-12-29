//! Vault request, save, use and removal tests.

use super::*;

/// A ReplayState over the Hot fixture, with a complete cold projection.
fn replay_vault_state() -> (ReplayState, Id, Id, Id) {
    vault_state()
}

#[test]
fn a_vault_request_waits_and_its_save_resumes_the_run() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ))
        .unwrap();

    let view = state
        .cold()
        .vault_request_value(&request)
        .expect("a recorded request");
    assert_eq!(view.run, run);
    assert_eq!(view.kind, VaultKind::Secret);
    assert!(view.pending());
    assert_eq!(state.vault_requests_for(owner), vec![view]);
    assert_eq!(state.vault_requests_for(Id::new()).len(), 0);
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert_eq!(state.runs[&run].vault_request, Some(request));
    assert_eq!(
        state.chats[&chat].status,
        ChatStatus::Waiting,
        "the Chat waits on the card"
    );
    assert!(!state.is_resumable(&state.runs[&run]));

    // The User saves the entry: the run continues, and the request waits
    // for the Bot's answer while it does not wait for the User.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                request,
                owner,
                "site-api-key",
                VaultBots::Chosen(vec![bot]),
                Some(request),
                None,
            ),
            6,
        ))
        .unwrap();
    let entry = state.vault_entry(request).expect("the saved entry");
    assert_eq!(entry.owner, owner);
    assert_eq!(entry.bots, VaultBots::Chosen(vec![bot]));
    assert!(
        state
            .cold()
            .vault_request_value(&request)
            .expect("the recorded request")
            .saved
    );
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert_eq!(state.runs[&run].vault_request, Some(request));
    assert_eq!(
        state.saved_vault_request(run),
        state.cold().vault_request_value(&request)
    );
    assert_eq!(
        state.vault_request_for(run),
        state.cold().vault_request_value(&request)
    );
    assert_eq!(
        state.vault_requests_for(owner).len(),
        0,
        "a saved request is not pending"
    );
    assert!(
        state.is_resumable(&state.runs[&run]),
        "a saved request is what a run resumes from"
    );

    // The Bot records its answer and no longer waits.
    state
        .apply(&acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "Saved the Vault entry \"site-api-key\".",
            }),
            7,
        ))
        .unwrap();
    assert_eq!(
        state.vault_answer(run, 1, "call-1"),
        Some("Saved the Vault entry \"site-api-key\".")
    );
    assert_eq!(state.vault_answer(run, 2, "call-1"), None);
    assert!(
        state
            .cold()
            .vault_request_value(&request)
            .expect("the recorded request")
            .answered
    );
    assert_eq!(state.runs[&run].vault_request, None);
    assert_eq!(state.saved_vault_request(run), None);
    assert!(!state.is_resumable(&state.runs[&run]));
    assert_eq!(state.chats[&chat].status, ChatStatus::Working);
}

#[test]
fn a_vault_request_names_its_run_and_what_it_replaces() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let run = Id::new();
    let other_run = Id::new();
    let request = Id::new();
    let existing = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    queue_run(&mut state, owner, bot, chat, other_run, 5);
    // The owner already holds the entry the request names.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(existing, owner, "site-api-key", VaultBots::All, None, None),
            6,
        ))
        .unwrap();
    let requested = |run: Id, request: Id, replace: Option<Id>| {
        vault_requested(request, run, chat, bot, owner, "site-api-key", replace)
    };
    // A taken name without a replacement is a reuse or a one-off candidate, not
    // a refusal: the request applies, the run waits, and the event records that
    // it replaces nothing.
    let applied = acted_event(
        EventKind::VaultRequested,
        Author::Bot(bot),
        owner,
        requested(run, request, None),
        7,
    );
    state.apply(&applied).unwrap();
    let view = state
        .cold()
        .vault_request_value(&request)
        .expect("the recorded request");
    assert_eq!(view.replace, None);
    assert!(view.pending());
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert_eq!(state.runs[&run].vault_request, Some(request));
    assert_eq!(applied.data["replace"], serde_json::Value::Null);
    // A request that replaces an entry its owner does not hold is refused.
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                vault_requested(
                    Id::new(),
                    other_run,
                    chat,
                    bot,
                    owner,
                    "site-api-key",
                    Some(Id::new()),
                ),
                8,
            ))
            .is_err(),
        "the replacement names another entry"
    );
    // An explicit replace names the entry it replaces, and that run waits too.
    let explicit = Id::new();
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            requested(other_run, explicit, Some(existing)),
            9,
        ))
        .unwrap();
    assert_eq!(
        state
            .cold()
            .vault_request_value(&explicit)
            .expect("the recorded request")
            .replace,
        Some(existing),
        "an explicit replace names the entry"
    );
    assert_eq!(state.runs[&other_run].status, RunStatus::Waiting);
    assert_eq!(state.runs[&other_run].vault_request, Some(explicit));

    // A recorded request is not recorded twice, and only the run's Bot, acting
    // for its User, writes one.
    let run_three = Id::new();
    queue_run(&mut state, owner, bot, chat, run_three, 10);
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                requested(run_three, request, None),
                11,
            ))
            .is_err(),
        "a request is recorded once"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(Id::new()),
                owner,
                requested(run_three, Id::new(), None),
                12,
            ))
            .is_err(),
        "another Bot writes no request of this run"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                Id::new(),
                vault_requested(Id::new(), run_three, chat, bot, owner, "other-key", None),
                13,
            ))
            .is_err(),
        "the request names the User the run acts for"
    );
    assert_eq!(state.cold().vault_requests_iter().count(), 2);
    assert_eq!(state.runs[&run_three].status, RunStatus::Queued);

    // Saving a persistent entry over the taken name without the replacement is
    // refused, and so is a save that does not keep what its request asked for.
    let new = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(
                    new,
                    owner,
                    "site-api-key",
                    VaultBots::All,
                    Some(request),
                    None
                ),
                14,
            ))
            .is_err(),
        "a persistent save may not repeat a name without replacing it"
    );
    let mut wrong_kind = vault_saved(
        new,
        owner,
        "site-api-key",
        VaultBots::All,
        Some(explicit),
        Some(existing),
    );
    wrong_kind["kind"] = serde_json::json!("key");
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                wrong_kind,
                15,
            ))
            .is_err(),
        "a save keeps the kind its request asked for"
    );
    // The replacement the request named is the one the save removes.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                new,
                owner,
                "site-api-key",
                VaultBots::All,
                Some(explicit),
                Some(existing),
            ),
            16,
        ))
        .unwrap();
    assert!(
        state.vault_entry(existing).is_none(),
        "the old entry is gone"
    );
    assert!(state.vault_entry(new).is_some());
    assert_eq!(state.vault_entries_of(owner).len(), 1);
    assert_eq!(state.vault_count(owner), 1);
    assert_eq!(
        state
            .vault_entry_named(owner, "site-api-key")
            .unwrap()
            .entry,
        new
    );
}

#[test]
fn a_vault_use_is_only_recorded_for_a_known_bot_and_computer() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let used = |bot: Id, computer: Id| {
        acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            5,
        )
    };

    assert!(state.apply(&used(bot, computer)).is_ok());
    assert!(state.vault_entry(entry).is_some(), "a use changes no entry");
    assert!(state.apply(&used(Id::new(), computer)).is_err());
    assert!(state.apply(&used(bot, Id::new())).is_err());
}

#[test]
fn a_vault_use_keeps_the_latest_use_of_an_entry() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let used_at = |at: i64, seq: i64| {
        let mut use_event = acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            seq,
        );
        use_event.at = Timestamp::from_microseconds(at).unwrap();
        use_event
    };

    assert_eq!(
        state.vault_last_use(entry),
        None,
        "an entry that was never used has no last use"
    );
    state.apply(&used_at(1_000_000, 5)).unwrap();
    assert_eq!(
        state.vault_last_use(entry),
        Some((Timestamp::from_microseconds(1_000_000).unwrap(), bot))
    );
    // A later use replaces the earlier timestamp.
    state.apply(&used_at(2_000_000, 6)).unwrap();
    assert_eq!(
        state.vault_last_use(entry),
        Some((Timestamp::from_microseconds(2_000_000).unwrap(), bot))
    );
}

#[test]
fn removing_a_vault_entry_clears_its_last_use() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            5,
        ))
        .unwrap();
    assert!(state.vault_last_use(entry).is_some());

    state
        .apply(&event(
            EventKind::VaultRemoved,
            Author::User(owner),
            serde_json::json!({"entry": entry}),
            6,
        ))
        .unwrap();

    assert_eq!(
        state.vault_last_use(entry),
        None,
        "a removed entry takes its use with it"
    );
}

#[test]
fn a_replacement_save_clears_the_replaced_entrys_last_use() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let computer = state.bots[&bot].computer;
    let old = Id::new();
    let new = Id::new();
    let run = Id::new();
    let request = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(old, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    queue_run(&mut state, owner, bot, chat, run, 5);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", Some(old)),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": old, "bot": bot, "computer": computer}),
            7,
        ))
        .unwrap();
    assert!(state.vault_last_use(old).is_some());

    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                new,
                owner,
                "site-api-key",
                VaultBots::All,
                Some(request),
                Some(old),
            ),
            8,
        ))
        .unwrap();

    assert!(
        state.vault_entry(old).is_none(),
        "the old entry is replaced"
    );
    assert_eq!(
        state.vault_last_use(old),
        None,
        "a replaced-away entry leaves no history"
    );
    assert_eq!(
        state.vault_last_use(new),
        None,
        "the replacement was never used"
    );
    // The replacement starts its own history only when a Bot uses it.
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": new, "bot": bot, "computer": computer}),
            9,
        ))
        .unwrap();
    assert!(state.vault_last_use(new).is_some());
}

#[test]
fn a_use_of_a_removed_entry_leaves_no_last_use() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::VaultRemoved,
            Author::User(owner),
            serde_json::json!({"entry": entry}),
            5,
        ))
        .unwrap();
    assert!(state.vault_entry(entry).is_none());

    // A use admitted after the removal (between selection and audit) is
    // still evidence of the Computer's exposure, but it is not history for
    // an entry that no longer exists.
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            6,
        ))
        .unwrap();

    assert_eq!(state.vault_last_use(entry), None);
    assert!(
        state.vault_use_seen(entry, computer),
        "the Computer's exposure is still recorded"
    );
}

#[test]
fn a_vault_entry_is_removed_by_its_owner_alone() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let stranger = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRemoved,
                Author::User(stranger),
                stranger,
                serde_json::json!({"entry": entry}),
                5,
            ))
            .is_err(),
        "a stranger removes nothing"
    );
    // The Bot removes an entry for the User it acts for.
    state
        .apply(&acted_event(
            EventKind::VaultRemoved,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry}),
            6,
        ))
        .unwrap();
    assert!(state.vault_entry(entry).is_none());
    assert!(state.vault_entries_of(owner).is_empty());
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"entry": entry}),
                7,
            ))
            .is_err(),
        "a removed entry cannot be removed again"
    );
}

#[test]
fn a_declined_vault_request_clears_the_wait_and_answers_nothing() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ))
        .unwrap();
    let declined = |user: Id, seq: i64| {
        acted_event(
            EventKind::VaultDeclined,
            Author::User(user),
            user,
            serde_json::json!({"request": request, "run": run, "user": user}),
            seq,
        )
    };

    // Only the acting User declines, and only once.
    let stranger = Id::new();
    assert!(state.apply(&declined(stranger, 6)).is_err());
    state.apply(&declined(owner, 7)).unwrap();
    assert!(
        state
            .cold()
            .vault_request_value(&request)
            .expect("the recorded request")
            .declined
    );
    assert!(
        !state
            .cold()
            .vault_request_value(&request)
            .expect("the recorded request")
            .pending()
    );
    assert_eq!(state.vault_requests_for(owner).len(), 0);
    assert_eq!(state.runs[&run].vault_request, None);
    // A repeated decline is idempotent: a record that already ended the Run
    // replays it without changing anything.
    state.apply(&declined(owner, 8)).unwrap();
    // The Bot answers its call after the decline and the Run continues.
    state
        .apply(&acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "no",
            }),
            9,
        ))
        .unwrap();
    // The Bot's own failed end decides what the run became.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "failed", "error": "declined"}),
            10,
        ))
        .unwrap();
    assert_eq!(state.run_record(run).unwrap().status, RunStatus::Failed);
    assert!(state.vault.is_empty(), "a decline saves no entry");
}

#[test]
fn a_vault_answer_needs_the_runs_bot_and_a_saved_request() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ))
        .unwrap();
    let answer = |author: Author, acting: Id, seq: i64| {
        acted_event(
            EventKind::VaultAnswered,
            author,
            acting,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "waiting",
            }),
            seq,
        )
    };
    // The request is not saved yet, and only the run's Bot answers.
    assert!(state.apply(&answer(Author::Bot(bot), owner, 6)).is_err());
    assert!(state.apply(&answer(Author::User(owner), owner, 7)).is_err());
    assert!(
        state
            .apply(&answer(Author::Bot(Id::new()), owner, 8))
            .is_err()
    );
    assert_eq!(state.vault_answer(run, 1, "call-1"), None);

    // Once the User saved the entry, the Bot's answer lands.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                request,
                owner,
                "site-api-key",
                VaultBots::Chosen(vec![bot]),
                Some(request),
                None,
            ),
            9,
        ))
        .unwrap();
    state.apply(&answer(Author::Bot(bot), owner, 10)).unwrap();
    assert_eq!(state.vault_answer(run, 1, "call-1"), Some("waiting"));
    assert!(
        state
            .cold()
            .vault_request_value(&request)
            .expect("the recorded request")
            .answered
    );
    assert_eq!(state.runs[&run].vault_request, None);
}

#[test]
fn a_vault_call_without_a_card_still_records_its_answer() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let run = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    // `list_credentials` and `delete_credential` answer without asking a card,
    // and so does a refused request.
    state
        .apply(&acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-2",
                "answer": "The Vault holds no entry I may use.",
            }),
            5,
        ))
        .unwrap();
    assert_eq!(
        state.vault_answer(run, 1, "call-2"),
        Some("The Vault holds no entry I may use.")
    );
    assert_eq!(state.runs[&run].vault_request, None);
}

#[test]
fn a_vault_update_is_authored_by_its_owner() {
    let (mut state, owner, _bot, _chat) = replay_vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let before = state.vault_entry(entry).cloned().unwrap();
    let stranger = Id::new();
    let update = vault_updated(
        entry,
        owner,
        "Stolen key",
        "Never.",
        VaultBots::All,
        true,
        Some(Id::new()),
    );

    // The payload names the real owner, but the author is another User:
    // the record's author rule admits any User, so the projection decides.
    assert!(
        state
            .apply(&event(
                EventKind::VaultUpdated,
                Author::User(stranger),
                update.clone(),
                5,
            ))
            .is_err(),
        "a foreign author may not edit the owner's entry"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultUpdated,
                Author::User(stranger),
                stranger,
                update,
                6,
            ))
            .is_err(),
        "a foreign User acting for themselves may not edit it either"
    );
    assert_eq!(
        state.vault_entry(entry).unwrap(),
        &before,
        "a refused update leaves the metadata and the cursor as they were"
    );
}

#[test]
fn a_vault_update_changes_what_the_user_reads_and_who_may_use_it() {
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let other_bot = Id::new();
    let sealed = Id::new();
    state
        .apply(&event(
            EventKind::VaultUpdated,
            Author::User(owner),
            vault_updated(
                entry,
                owner,
                "Production key",
                "Use it for deploys.",
                VaultBots::Chosen(vec![bot]),
                true,
                Some(sealed),
            ),
            5,
        ))
        .unwrap();

    let view = state.vault_entry(entry).expect("the edited entry");
    assert_eq!(view.label, "Production key");
    assert_eq!(view.hint, "Use it for deploys.");
    assert_eq!(view.bots, VaultBots::Chosen(vec![bot]));
    assert_eq!(view.kind, VaultKind::Secret, "the kind never changes");
    assert_eq!(view.name, "site-api-key", "the name never changes");
    assert_eq!(view.owner, owner);
    assert_eq!(
        view.sealed,
        Some(sealed),
        "a replacement selects the sealed generation it names"
    );
    assert_eq!(
        view.seq,
        Seq::from_i64(5).unwrap(),
        "the last change's cursor is what a client reads"
    );
    assert_eq!(
        state.usable_vault_entries(owner, bot, None).len(),
        1,
        "the new Bots decide the next action"
    );
    assert!(
        state
            .usable_vault_entries(owner, other_bot, None)
            .is_empty(),
        "a Bot the edit no longer names may not use the entry"
    );

    // An update that names no entry, another User's entry, or an owner
    // that is no User is refused and changes nothing.
    let before = state.vault_entry(entry).cloned().unwrap();
    let stranger = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(stranger),
            serde_json::json!({"display_name": "Eve", "is_admin": false}),
            6,
        ))
        .unwrap();
    for (data, seq) in [
        (
            vault_updated(
                Id::new(),
                owner,
                "Nowhere",
                "Nothing.",
                VaultBots::All,
                false,
                None,
            ),
            7,
        ),
        (
            vault_updated(
                entry,
                stranger,
                "Stolen",
                "Never.",
                VaultBots::All,
                false,
                None,
            ),
            8,
        ),
        (
            vault_updated(
                entry,
                Id::new(),
                "Unknown",
                "Nowhere.",
                VaultBots::All,
                false,
                None,
            ),
            9,
        ),
    ] {
        assert!(
            state
                .apply(&event(
                    EventKind::VaultUpdated,
                    Author::User(owner),
                    data,
                    seq,
                ))
                .is_err(),
            "a refused update leaves the projection as it was"
        );
    }
    assert_eq!(state.vault_entry(entry).unwrap(), &before);
}

/// Applies one event that must advance the Vault redaction epoch.
fn assert_advances_redaction_epoch(state: &mut ReplayState, event: Event) {
    let before = state.vault_redaction_epoch();
    state
        .apply(&event)
        .unwrap_or_else(|error| panic!("{} applies: {error}", event.kind.as_str()));
    assert_eq!(
        state.vault_redaction_epoch(),
        before + 1,
        "{} advances the Vault redaction epoch",
        event.kind.as_str()
    );
}

#[test]
fn every_vault_event_and_run_end_advances_the_redaction_epoch() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let computer = state.bots[&bot].computer;
    assert_eq!(
        state.vault_redaction_epoch(),
        0,
        "a record without Vault changes starts at epoch zero"
    );

    let entry = Id::new();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    assert_eq!(
        state.vault_redaction_epoch(),
        0,
        "an unrelated event leaves the epoch alone"
    );

    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(
                entry,
                owner,
                "site-api-key",
                VaultBots::Chosen(vec![bot]),
                Some(request),
                None,
            ),
            6,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "Saved the Vault entry \"site-api-key\".",
            }),
            7,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            8,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        event(
            EventKind::VaultUpdated,
            Author::User(owner),
            vault_updated(
                entry,
                owner,
                "Rotated key",
                "Use it for deploys.",
                VaultBots::Chosen(vec![bot]),
                true,
                Some(Id::new()),
            ),
            9,
        ),
    );

    // A second Run asks for an entry the owner already holds; a one-off grant
    // admits it for that Run alone.
    let existing = Id::new();
    assert_advances_redaction_epoch(
        &mut state,
        event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(existing, owner, "other-key", VaultBots::All, None, None),
            10,
        ),
    );
    let run_two = Id::new();
    let request_two = Id::new();
    queue_run(&mut state, owner, bot, chat, run_two, 11);
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request_two, run_two, chat, bot, owner, "other-key", None),
            12,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultRequestGranted,
            Author::User(owner),
            owner,
            serde_json::json!({
                "request": request_two,
                "run": run_two,
                "entry": existing,
                "bot": bot,
                "persistent": false,
            }),
            13,
        ),
    );

    // A declined request and an expired request both touch Vault state.
    let run_three = Id::new();
    let request_three = Id::new();
    queue_run(&mut state, owner, bot, chat, run_three, 14);
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(
                request_three,
                run_three,
                chat,
                bot,
                owner,
                "declined-key",
                None,
            ),
            15,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultDeclined,
            Author::User(owner),
            owner,
            serde_json::json!({
                "request": request_three,
                "run": run_three,
                "user": owner,
            }),
            16,
        ),
    );
    let run_four = Id::new();
    let request_four = Id::new();
    queue_run(&mut state, owner, bot, chat, run_four, 17);
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(
                request_four,
                run_four,
                chat,
                bot,
                owner,
                "expired-key",
                None,
            ),
            18,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::CredentialExpired,
            Author::Bot(bot),
            owner,
            serde_json::json!({"request": request_four, "run": run_four}),
            19,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        event(
            EventKind::VaultRemoved,
            Author::User(owner),
            serde_json::json!({"entry": existing}),
            20,
        ),
    );
    // A Run end drops the Run's one-off grants and entries.
    assert_advances_redaction_epoch(
        &mut state,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run_two, "status": "succeeded"}),
            21,
        ),
    );
}

#[test]
fn bot_deletion_and_user_removal_advance_the_redaction_epoch() {
    // A Bot deletion narrows every Vault entry that named the Bot.
    let (mut state, owner, bot, _chat) = replay_vault_state();
    let entry = Id::new();
    assert_advances_redaction_epoch(
        &mut state,
        event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(
                entry,
                owner,
                "site-api-key",
                VaultBots::Chosen(vec![bot]),
                None,
                None,
            ),
            4,
        ),
    );
    assert_advances_redaction_epoch(
        &mut state,
        event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            5,
        ),
    );

    // A User removal discards that User's Runs and one-off grants.
    let mut state = State::default();
    let owner = Id::new();
    let member = Id::new();
    for (user, admin, seq) in [(owner, true, 1), (member, false, 2)] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(user),
                serde_json::json!({"display_name": user.to_string(), "is_admin": admin}),
                seq,
            ))
            .unwrap();
    }
    assert_eq!(state.vault_redaction_epoch(), 0);
    let before = state.vault_redaction_epoch();
    state
        .apply(&event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            3,
        ))
        .unwrap();
    assert_eq!(
        state.vault_redaction_epoch(),
        before + 1,
        "a User removal advances the Vault redaction epoch"
    );
}

#[test]
fn a_rejected_vault_event_and_an_unrelated_event_leave_the_epoch_alone() {
    let (mut state, owner, bot, chat) = replay_vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let before = state.vault_redaction_epoch();
    assert!(
        state
            .apply(&event(
                EventKind::VaultRemoved,
                Author::User(owner),
                serde_json::json!({"entry": Id::new()}),
                5,
            ))
            .is_err(),
        "a removal of an unknown entry is refused"
    );
    assert_eq!(
        state.vault_redaction_epoch(),
        before,
        "a rejected event never moves the epoch"
    );
    let run = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 6);
    assert_eq!(state.vault_redaction_epoch(), before);
}

#[test]
fn the_redaction_epoch_is_in_memory_and_travels_through_a_delta() {
    let (replayed, owner, _bot, _chat) = replay_vault_state();
    let base = replayed.hot().clone();
    let entry = Id::new();
    let mut overlay = OverlayState::new(&base);
    apply_event(
        &mut overlay,
        &mut ColdStore::complete(),
        &event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ),
    )
    .unwrap();
    let delta = overlay.into_delta();
    let mut applied = base.clone();
    delta.into_apply(&mut applied);
    assert_eq!(
        applied.vault_redaction_epoch(),
        base.vault_redaction_epoch() + 1,
        "an overlay event carries its epoch change in the delta"
    );

    let encoded = serde_json::to_value(&applied).unwrap();
    assert!(
        encoded.get("vault_redaction_epoch").is_none(),
        "the epoch is process-local and never persisted"
    );
    let restored: State = serde_json::from_value(encoded).unwrap();
    assert_eq!(
        restored.vault_redaction_epoch(),
        0,
        "a restored State never matches an older cache entry"
    );
}
