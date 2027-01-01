use std::collections::BTreeMap;

use super::super::*;
use super::test_support::*;
use neha::surface::{SshAuthInput, VaultSet, VaultUpdate};
use sqlx::Connection as _;

/// Records one Space with an owner, a Bot on a Hosted Computer, its Chat,
/// and one queued run in a command of its own.
///
/// The run names the command it started, so a decline can confirm it.
async fn vault_space() -> (TestSpace, Account, Id, Id, Id, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let command = Id::new();
    space
        .record(
            command,
            "vault-space",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat, "owner": owner.id, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": Id::new(),
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    (space, owner, bot, chat, run, command)
}

/// Records one credential request of a run, and returns it.
async fn vault_request(
    space: &TestSpace,
    owner: Account,
    bot: Id,
    chat: Id,
    run: Id,
    name: &str,
    replace: Option<Id>,
) -> Id {
    let request = Id::new();
    space
        .record(
            Id::new(),
            "vault-request",
            vec![
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": request,
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner.id,
                        "step": 1,
                        "index": 0,
                        "call": "call-1",
                        "kind": "secret",
                        "name": name,
                        "label": "Site API key",
                        "purpose": "Use it to call the site.",
                        "replace": replace,
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    request
}

fn secret_set(value: &str) -> VaultSet {
    secret_named("site-api-key", value)
}

fn secret_named(name: &str, value: &str) -> VaultSet {
    VaultSet {
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: "Site API key".to_owned(),
        hint: "Use it to call the site.".to_owned(),
        value: Some(value.to_owned().into()),
        template: None,
        schema: None,
        values: None,
        secrets: None,
        bots: None,
    }
}

/// Answers a credential request with the legacy single value.
async fn vault_submit(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    request: Id,
    value: String,
) -> Result<Outcome, ApiError> {
    super::super::vault_submit(
        &context.vault_env(),
        account,
        command_id,
        fingerprint,
        request,
        Some(value.into()),
        None,
        None,
        None,
        false,
    )
    .await
}

/// Replaces a legacy entry's single value.
async fn vault_replace(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    entry: Id,
    value: String,
) -> Result<Outcome, ApiError> {
    super::super::vault_replace(
        &context.vault_env(),
        account,
        command_id,
        fingerprint,
        entry,
        Some(value.into()),
        None,
    )
    .await
}

/// Records one schema-shaped credential request of a run, and returns it.
#[allow(clippy::too_many_arguments)]
async fn structured_vault_request(
    space: &TestSpace,
    owner: Account,
    bot: Id,
    chat: Id,
    run: Id,
    name: &str,
    template: neha::vault::VaultTemplate,
    defaults: Option<BTreeMap<String, serde_json::Value>>,
    replace: Option<Id>,
) -> Id {
    let request = Id::new();
    let mut data = json!({
        "request": request,
        "run": run,
        "chat": chat,
        "bot": bot,
        "acting": owner.id,
        "step": 1,
        "index": 0,
        "call": "call-2",
        "kind": "secret",
        "name": name,
        "label": "Server key",
        "purpose": "Reach the server.",
        "replace": replace,
        "template": template,
        "defaults": defaults,
    });
    data["schema"] = json!(null);
    space
        .record(
            Id::new(),
            "structured-vault-request",
            vec![
                EventDraft::new(EventKind::VaultRequested, Author::Bot(bot), data)
                    .at_version(2)
                    .acting(owner.id),
            ],
            json!({}),
        )
        .await;

    request
}

/// Answers one Vault listing the way the command handler does: the
/// record-backed part under the state lock, then the readable probes with
/// the lock released.
async fn list(space: &TestSpace, viewer: Id, chat: Option<Id>) -> Value {
    let requests = match chat {
        Some(chat) => space
            .plane
            .store
            .reader()
            .vault_requests_in_chat(viewer, chat, None)
            .await
            .unwrap(),
        None => space
            .plane
            .store
            .reader()
            .pending_vault_requests(Some(viewer), None, false)
            .await
            .unwrap(),
    };
    let listing =
        super::super::vault_listing(&space.plane.state.read().unwrap(), viewer, chat, &requests);

    super::super::vault_list_json(
        listing,
        space.plane.store.backend(),
        space.plane.secrets.as_ref(),
        &space.plane.state,
    )
    .await
}

/// Opens one Vault entry's value through the generation its projection
/// names, the way delivery does.
async fn vault_value(space: &TestSpace, entry: Id) -> Option<neha::vault::SecretString> {
    let (owner, sealed) = {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry)?;
        (view.owner, view.sealed?)
    };
    let rows = space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .ok()?;
    let row = rows.get(&entry)?.clone();
    space
        .plane
        .secrets
        .open_vault_value(entry, owner, sealed, &row.ciphertext)
        .ok()
}

/// The number of stored rows for one entry.
async fn vault_row_count(space: &TestSpace, entry: Id) -> usize {
    space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .unwrap()
        .len()
}

/// Damages the stored bytes of the generation the projection names.
async fn corrupt_vault_value(space: &TestSpace, entry: Id) {
    let mut connection =
        sqlx::SqliteConnection::connect(space.home.db_path().to_string_lossy().as_ref())
            .await
            .unwrap();
    sqlx::query("UPDATE vault_values SET ciphertext = ? WHERE entry = ?")
        .bind(b"not a sealed value".to_vec())
        .bind(entry.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
}

/// The sealed generation the projection names for one entry.
fn vault_sealed(space: &TestSpace, entry: Id) -> Option<Id> {
    space
        .plane
        .state
        .read()
        .unwrap()
        .vault_entry(entry)
        .and_then(|entry| entry.sealed)
}

/// The entry one command's answer names.
/// Records one `neha.vault.used` event for an entry, the way an action
/// that delivered it does.
async fn record_vault_use(space: &TestSpace, owner: Id, bot: Id, entry: Id) {
    let computer = space
        .plane
        .state
        .read()
        .unwrap()
        .bots
        .get(&bot)
        .map(|bot| bot.computer)
        .expect("the using Bot exists");
    space
        .record(
            Id::new(),
            "vault-used",
            vec![
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(bot),
                    json!({"entry": entry, "bot": bot, "computer": computer}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
}

fn answered_entry(outcome: &super::super::Outcome) -> Id {
    outcome.result["entry"]
        .as_str()
        .expect("an entry id")
        .parse()
        .expect("an entry id")
}

#[tokio::test]
async fn a_user_saves_lists_and_removes_their_vault_entries_only() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let stranger = account(false);
    // The stranger acts in no Chat, so no event names them; only their
    // own saves are theirs to see and remove.
    let command = Id::new();
    let fingerprint = "set".to_owned();
    let saved = super::super::vault_set(
        &context,
        &owner,
        command,
        fingerprint.clone(),
        secret_set("sk-live-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    assert_eq!(saved.result["user"], json!(owner.id));
    assert!(saved.committed.is_some());
    assert_eq!(
        space
            .plane
            .store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(owner.id),
        "the receipt names the User who ran the command"
    );
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("sk-live-value")
    );
    assert!(
        !serde_json::to_string(&saved.events)
            .unwrap()
            .contains("sk-live-value"),
        "the value is never in the record"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the saved entry");
        assert_eq!(view.owner, owner.id);
        assert_eq!(view.kind, VaultKind::Secret);
        assert_eq!(view.bots, VaultBots::All);
        assert_eq!(state.vault_count(owner.id), 1);
    }

    // A retry of the same command replays its answer and saves nothing.
    let replay =
        super::super::vault_set(&context, &owner, command, fingerprint, secret_set("other"))
            .await
            .unwrap();
    assert_eq!(replay.result, saved.result);
    assert!(replay.events.is_empty());
    assert_eq!(space.plane.state.read().unwrap().vault_count(owner.id), 1);

    // The same name twice is refused, and so is a bad value; neither
    // writes anything and neither answer carries the value.
    let duplicate = refused(
        super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-again".to_owned(),
            secret_set("sk-live-value"),
        )
        .await,
    );
    assert_eq!(duplicate.code(), ErrorCode::InvalidArgument);
    let bad_value = refused(
        super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "bad-value".to_owned(),
            secret_set("two\nlines-hunter2"),
        )
        .await,
    );
    assert_eq!(bad_value.code(), ErrorCode::InvalidArgument);
    assert!(
        !bad_value.to_string().contains("hunter2"),
        "a refusal never carries the value"
    );
    let unusable_kind = refused(
        super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "unusable-kind".to_owned(),
            VaultSet {
                kind: VaultKind::Login,
                ..secret_set("sk-live-value")
            },
        )
        .await,
    );
    assert_eq!(unusable_kind.code(), ErrorCode::InvalidArgument);
    assert_eq!(space.plane.state.read().unwrap().vault_count(owner.id), 1);

    // The stranger's Vault is empty, and the owner's entry is not theirs.
    let stranger_list = list(&space, stranger.id, None).await;
    assert_eq!(stranger_list["entries"], json!([]));
    assert_eq!(stranger_list["requests"], json!([]));
    let error = refused(
        super::super::vault_remove(&context, &stranger, Id::new(), "remove".to_owned(), entry)
            .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The owner's list carries the entry's metadata and no value.
    let listed = list(&space, owner.id, None).await;
    assert_eq!(listed["entries"].as_array().unwrap().len(), 1);
    assert_eq!(listed["entries"][0]["entry"], json!(entry));
    assert_eq!(listed["entries"][0]["name"], json!("site-api-key"));
    assert_eq!(listed["entries"][0]["owner"], json!(owner.id));
    assert_eq!(listed["entries"][0]["bots"], json!("all"));
    assert!(listed["entries"][0].get("value").is_none());
    assert_eq!(listed["requests"], json!([]));

    // The owner removes the entry: the record and the sealed value go.
    let removed =
        super::super::vault_remove(&context, &owner, Id::new(), "remove".to_owned(), entry)
            .await
            .unwrap();
    assert_eq!(removed.result["entry"], json!(entry));
    assert!(removed.committed.is_some());
    assert_eq!(vault_value(&space, entry).await, None);
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.vault.is_empty());
        assert_eq!(state.vault_count(owner.id), 0);
    }
    // A removed entry answers as absent.
    let error = refused(
        super::super::vault_remove(&context, &owner, Id::new(), "remove".to_owned(), entry).await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_vault_command_fingerprint_is_keyed_with_the_space_master_key() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let set = secret_set("sk-live-value");
    let unkeyed = super::super::fingerprint(&CommandCall::VaultSet(set.clone())).unwrap();
    let command = Id::new();
    let saved = super::super::execute(
        &context,
        &owner,
        &session,
        command,
        CommandCall::VaultSet(set.clone()),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    let stored = space
        .plane
        .store
        .command(command)
        .await
        .unwrap()
        .unwrap()
        .fingerprint;
    assert_ne!(
        stored, unkeyed,
        "a Vault command's fingerprint is not the unkeyed digest"
    );
    assert!(stored.starts_with("v2:"), "{stored}");

    // A second Space has another master key, so the same command stores
    // another fingerprint: a stolen command table confirms no value.
    let (other, other_owner, _other_bot, _other_chat, _other_run, _other_command) =
        vault_space().await;
    let other_context = other.context();
    let other_command = Id::new();
    super::super::execute(
        &other_context,
        &other_owner,
        &session,
        other_command,
        CommandCall::VaultSet(set),
    )
    .await
    .unwrap();
    let other_stored = other
        .plane
        .store
        .command(other_command)
        .await
        .unwrap()
        .unwrap()
        .fingerprint;
    assert_ne!(
        stored, other_stored,
        "two Spaces key their Vault fingerprints differently"
    );

    // A submit is keyed the same way.
    let request = vault_request(&space, owner.clone(), bot, chat, run, "other-key", None).await;
    let submit = CommandCall::VaultSubmit {
        request,
        value: "sk-live-value".to_owned().into(),
    };
    let unkeyed_submit = super::super::fingerprint(&submit).unwrap();
    let submit_command = Id::new();
    super::super::execute(&context, &owner, &session, submit_command, submit)
        .await
        .unwrap();
    let stored_submit = space
        .plane
        .store
        .command(submit_command)
        .await
        .unwrap()
        .unwrap()
        .fingerprint;
    assert_ne!(stored_submit, unkeyed_submit);
    assert!(stored_submit.starts_with("v2:"), "{stored_submit}");

    // A replace hides its value the same way.
    let replace = CommandCall::VaultReplace {
        entry,
        value: Some("sk-replaced-value".to_owned().into()),
        secrets: None,
    };
    let unkeyed_replace = super::super::fingerprint(&replace).unwrap();
    let replace_command = Id::new();
    super::super::execute(&context, &owner, &session, replace_command, replace)
        .await
        .unwrap();
    let stored_replace = space
        .plane
        .store
        .command(replace_command)
        .await
        .unwrap()
        .unwrap()
        .fingerprint;
    assert_ne!(stored_replace, unkeyed_replace);
    assert!(stored_replace.starts_with("v2:"), "{stored_replace}");
}

#[tokio::test]
async fn a_vault_submit_saves_the_entry_for_the_request_and_resumes_the_run() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    let context = space.context();
    let stranger = account(false);

    // The card is listed for the acting User, without a value.
    let listed = list(&space, owner.id, None).await;
    assert_eq!(listed["entries"], json!([]));
    assert_eq!(listed["requests"].as_array().unwrap().len(), 1);
    assert_eq!(listed["requests"][0]["request"], json!(request));
    assert_eq!(listed["requests"][0]["run"], json!(run));
    assert_eq!(
        listed["requests"][0]["purpose"],
        json!("Use it to call the site.")
    );
    assert_eq!(listed["requests"][0]["replace"], json!(null));
    assert!(listed["requests"][0].get("value").is_none());

    // Only the acting User answers.
    let forbidden = refused(
        vault_submit(
            &context,
            &stranger,
            Id::new(),
            "submit".to_owned(),
            request,
            "sk-live-value".to_owned(),
        )
        .await,
    );
    assert_eq!(forbidden.code(), ErrorCode::Forbidden);
    assert_eq!(list(&space, owner.id, None).await["entries"], json!([]));

    // The acting User's answer saves the request's entry and resumes the
    // run, and no answer carries the value.
    let submit_command = Id::new();
    let submitted = vault_submit(
        &context,
        &owner,
        submit_command,
        "submit".to_owned(),
        request,
        "sk-live-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(submitted.result["request"], json!(request));
    assert_eq!(submitted.result["entry"], json!(request));
    assert_eq!(submitted.result["run"], json!(run));
    assert_eq!(submitted.queued, vec![bot]);
    assert_eq!(
        vault_value(&space, request).await.as_deref(),
        Some("sk-live-value")
    );
    assert!(
        !serde_json::to_string(&submitted.events)
            .unwrap()
            .contains("sk-live-value"),
        "the save event carries metadata only"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state
            .vault_entry(request)
            .expect("the request is the entry");
        assert_eq!(view.owner, owner.id);
        assert_eq!(view.name, "site-api-key");
        assert_eq!(view.label, "Site API key");
        assert_eq!(view.hint, "Use it to call the site.");
        assert_eq!(view.bots, VaultBots::Chosen(vec![bot]));
        assert_eq!(
            state.runs[&run].status,
            neha_record::state::RunStatus::Running
        );
        assert_eq!(state.runs[&run].vault_request, Some(request));
    }
    {
        let request_view = space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .expect("VaultRequest stays in SQL");
        assert!(request_view.saved);
        assert!(!request_view.pending());
        assert!(
            space
                .plane
                .store
                .reader()
                .pending_vault_requests(Some(owner.id), None, false)
                .await
                .unwrap()
                .is_empty()
        );
    }

    // A second answer conflicts.
    let conflict = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit-again".to_owned(),
            request,
            "sk-live-value".to_owned(),
        )
        .await,
    );
    assert_eq!(conflict.code(), ErrorCode::Conflict);

    // A retry of the first answer replays it and saves nothing more.
    let replay = vault_submit(
        &context,
        &owner,
        submit_command,
        "submit".to_owned(),
        request,
        "sk-live-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(replay.result, submitted.result);
    assert!(replay.events.is_empty());
}

#[tokio::test]
async fn a_card_replacement_upgrades_the_entry_in_place_and_keeps_a_later_replacement() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let old = answered_entry(
        &super::super::vault_set(
            &context.vault_env(),
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-card-old-value"),
        )
        .await
        .unwrap(),
    );
    let request = vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        Some(old),
    )
    .await;
    let command = Id::new();
    let submitted = vault_submit(
        &context,
        &owner,
        command,
        "submit".to_owned(),
        request,
        "sk-card-new-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(
        submitted.result["entry"],
        json!(old),
        "the entry is upgraded in place, not replaced"
    );
    assert_eq!(
        vault_row_count(&space, old).await,
        1,
        "the existing row is overwritten"
    );
    assert_eq!(
        vault_value(&space, old).await.as_deref(),
        Some("sk-card-new-value")
    );
    {
        let state = space.plane.state.read().unwrap();
        let entry = state.vault_entry(old).expect("the upgraded entry");
        assert_eq!(entry.label, "Site API key");
        assert_eq!(entry.hint, "Use it to call the site.");
        assert_eq!(
            entry.bots,
            VaultBots::All,
            "an entry shared with every Bot stays shared with every Bot"
        );
    }
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .granted_entry,
        Some(old),
        "the request is fulfilled by the upgraded entry"
    );

    vault_replace(
        &context,
        &owner,
        Id::new(),
        "later-replace".to_owned(),
        old,
        "sk-card-latest-value".to_owned(),
    )
    .await
    .unwrap();
    let replay = vault_submit(
        &context,
        &owner,
        command,
        "submit".to_owned(),
        request,
        "sk-card-new-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(replay.result, submitted.result);
    assert_eq!(
        vault_value(&space, old).await.as_deref(),
        Some("sk-card-latest-value"),
        "replaying the card does not overwrite the later replacement"
    );
}

#[tokio::test]
async fn a_selection_revoked_before_the_read_is_unavailable() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-revoked-value"),
        )
        .await
        .unwrap(),
    );
    let selected = {
        let state = space.plane.state.read().unwrap();
        state
            .usable_vault_entries(owner.id, bot, None)
            .into_iter()
            .find(|view| view.entry == entry)
            .map(|view| super::super::VaultValueRef {
                entry: view.entry,
                owner: view.owner,
                sealed: view.sealed,
                strict: None,
            })
            .unwrap()
    };
    let mut values = space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .unwrap();
    space
        .plane
        .state
        .write()
        .unwrap()
        .vault
        .iter_mut()
        .find(|view| view.entry == entry)
        .expect("the entry")
        .bots = VaultBots::Chosen(vec![Id::new()]);

    let read = super::super::read_selected_vault_value(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        None,
        selected,
        &mut values,
    )
    .await
    .unwrap();

    assert!(matches!(read, super::super::VaultRead::Unavailable));
}

#[tokio::test]
async fn a_historical_batch_query_failure_withholds_the_output() {
    let (space, owner, bot, _chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    save_runtime_entry(&space, owner, entry, "site-api-key", "sk-history-value").await;
    record_vault_use(&space, owner, bot, entry).await;
    let mut connection =
        sqlx::SqliteConnection::connect(space.home.db_path().to_string_lossy().as_ref())
            .await
            .unwrap();
    sqlx::query("DROP TABLE vault_values")
        .execute(&mut connection)
        .await
        .unwrap();
    let runtime = vault_runtime(&space, (owner, bot, _chat, run), workspace.path());

    let result = runtime
        .finalize_result(
            neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full("output")),
            &super::super::VaultSelection::default(),
        )
        .await;

    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_SUCCESS
    );
}

#[tokio::test]
async fn historical_erasure_skips_deleted_and_foreign_entries() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let deleted = Id::new();
    save_runtime_entry(&space, owner, deleted, "site-api-key", "sk-deleted-value").await;
    record_vault_use(&space, owner, bot, deleted).await;
    space
        .record(
            Id::new(),
            "delete-history",
            vec![EventDraft::new(
                EventKind::VaultRemoved,
                Author::User(owner),
                json!({"entry": deleted}),
            )],
            json!({}),
        )
        .await;
    let foreign = Id::new();
    space.plane.state.write().unwrap().vault.push(VaultView {
        entry: foreign,
        owner: Id::new(),
        kind: VaultKind::Secret,
        name: "foreign-key".to_owned(),
        label: "Foreign key".to_owned(),
        hint: "Not ours.".to_owned(),
        bots: VaultBots::All,
        template: None,
        schema: None,
        values: None,
        ephemeral_run: None,
        sealed: Some(Id::new()),
        seq: Seq::ZERO,
    });
    record_vault_use(&space, owner, bot, foreign).await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    let result = runtime
        .finalize_result(
            neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full("safe output")),
            &super::super::VaultSelection::default(),
        )
        .await;

    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(result.output.text, "safe output");
}

#[tokio::test]
async fn a_replaced_unreadable_historical_value_withholds_the_output() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    save_runtime_entry(&space, owner, entry, "site-api-key", "sk-old-value").await;
    record_vault_use(&space, owner, bot, entry).await;
    let old_sealed = vault_sealed(&space, entry).expect("the old generation");
    let new_sealed = Id::new();
    let ciphertext = space
        .plane
        .secrets
        .seal_vault_value(entry, owner, new_sealed, "sk-new-value")
        .unwrap();
    space
        .record_with_vault(
            Id::new(),
            "replace-history",
            vec![
                EventDraft::new(
                    EventKind::VaultUpdated,
                    Author::User(owner),
                    json!({
                        "entry": entry,
                        "owner": owner,
                        "label": "Site API key",
                        "hint": "Use it to call the site.",
                        "bots": "all",
                        "value_replaced": true,
                        "sealed": new_sealed,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner,
                sealed: new_sealed,
                ciphertext,
            }],
        )
        .await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    let selection = super::super::VaultSelection {
        unreadable: vec![super::super::UnreadableSecret {
            entry,
            name: "site-api-key".to_owned(),
            sealed: Some(old_sealed),
        }],
        ..super::super::VaultSelection::default()
    };

    let result = runtime
        .finalize_result(
            neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                "the workspace still holds sk-old-value",
            )),
            &selection,
        )
        .await;

    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_SUCCESS
    );
}

#[tokio::test]
async fn a_historical_value_whose_generation_changed_while_read_withholds() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    save_runtime_entry(&space, owner, entry, "site-api-key", "sk-old-value").await;
    let old_sealed = vault_sealed(&space, entry).expect("the old generation");
    let new_sealed = Id::new();
    let ciphertext = space
        .plane
        .secrets
        .seal_vault_value(entry, owner, new_sealed, "sk-new-value")
        .unwrap();
    space
        .record_with_vault(
            Id::new(),
            "replace-during-history",
            vec![
                EventDraft::new(
                    EventKind::VaultUpdated,
                    Author::User(owner),
                    json!({
                        "entry": entry,
                        "owner": owner,
                        "label": "Site API key",
                        "hint": "Use it to call the site.",
                        "bots": "all",
                        "value_replaced": true,
                        "sealed": new_sealed,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner,
                sealed: new_sealed,
                ciphertext,
            }],
        )
        .await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    // This is the historical entry as the projection named it when the
    // action selected it; the stored row now names a different generation.
    let historical = super::super::VaultValueRef {
        entry,
        owner,
        sealed: Some(old_sealed),
        strict: Some(Some(old_sealed)),
    };
    assert!(
        runtime
            .historical_values(&space.plane.secrets, vec![historical])
            .await
            .is_none(),
        "a changed generation must not be scrubbed as the old value"
    );
}

#[tokio::test]
async fn a_deleted_strict_historical_entry_is_skipped() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    // The selection named a generation, then the entry was deleted before
    // the historical query; a deleted entry is skipped, not withheld.
    let historical = super::super::VaultValueRef {
        entry: Id::new(),
        owner,
        sealed: Some(Id::new()),
        strict: Some(Some(Id::new())),
    };

    let values: Option<Vec<neha::vault::SecretString>> = runtime
        .historical_values(&space.plane.secrets, vec![historical])
        .await;
    assert_eq!(values, Some(Vec::new()));
}

#[tokio::test]
async fn historical_values_are_clearing_owners() {
    use zeroize::Zeroize as _;

    fn clearing<T: zeroize::Zeroize + zeroize::ZeroizeOnDrop>() {}
    clearing::<neha::vault::SecretString>();

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    save_runtime_entry(&space, owner, entry, "site-api-key", "sk-historical-value").await;
    let sealed = vault_sealed(&space, entry);
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    let historical = super::super::VaultValueRef {
        entry,
        owner,
        sealed,
        strict: None,
    };
    let mut values: Vec<neha::vault::SecretString> = runtime
        .historical_values(&space.plane.secrets, vec![historical])
        .await
        .expect("the historical value resolves");
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].as_str(), "sk-historical-value");
    values[0].zeroize();
    assert!(values[0].as_str().is_empty());
}

#[tokio::test]
async fn an_unreadable_value_carries_the_generation_it_could_not_open() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-corrupt-value"),
        )
        .await
        .unwrap(),
    );
    let sealed = vault_sealed(&space, entry).expect("the saved generation");
    corrupt_vault_value(&space, entry).await;
    let mut values = space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .unwrap();
    let selected = super::super::VaultValueRef {
        entry,
        owner: owner.id,
        sealed: Some(sealed),
        strict: None,
    };

    let read = super::super::read_selected_vault_value(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        _bot,
        None,
        selected,
        &mut values,
    )
    .await
    .unwrap();

    assert!(
        matches!(read, super::super::VaultRead::Unreadable(Some(found)) if found == sealed),
        "the unreadable result carries the generation it could not open"
    );
}

#[tokio::test]
async fn a_final_replacement_does_not_hide_the_unreadable_generation() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let entry = answered_entry(
        &super::super::vault_set(
            &context.vault_env(),
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-old-value"),
        )
        .await
        .unwrap(),
    );
    let old_sealed = vault_sealed(&space, entry).expect("the old generation");
    vault_replace(
        &context,
        &owner,
        Id::new(),
        "replace".to_owned(),
        entry,
        "sk-new-value".to_owned(),
    )
    .await
    .unwrap();
    let mut values = space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .unwrap();
    let selected = super::super::VaultValueRef {
        entry,
        owner: owner.id,
        sealed: Some(old_sealed),
        strict: None,
    };

    // One attempt: the old generation is opened, the projection names the
    // healthy new one, and the retry budget ends. The result must name the
    // old generation, so a historical scrub cannot treat the new value as
    // the one the Computer already holds.
    let read = super::super::read_selected_vault_value_bounded(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        None,
        selected,
        &mut values,
        1,
    )
    .await
    .unwrap();

    assert!(
        matches!(read, super::super::VaultRead::Unreadable(Some(found)) if found == old_sealed),
        "the exhausted retry names the generation it last tried"
    );
}

#[tokio::test]
async fn a_vault_submit_refuses_a_bad_value_before_it_seals_anything() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    let context = space.context();
    let last = space.plane.store.last_seq().await.unwrap();

    let error = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit-bad".to_owned(),
            request,
            "two\nlines".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        !error.to_string().contains("two"),
        "a refusal never carries the value"
    );
    assert_eq!(vault_value(&space, request).await, None);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), last);
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .pending(),
        "the card stays"
    );
}

#[tokio::test]
async fn a_declined_request_resumes_the_run_and_the_queue_continues() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    let context = space.context();
    let context = context.vault_env();
    let stranger = account(false);

    let forbidden = refused(
        super::super::vault_decline(
            &context,
            &stranger,
            Id::new(),
            "decline".to_owned(),
            request,
        )
        .await,
    );
    assert_eq!(forbidden.code(), ErrorCode::Forbidden);

    let declined =
        super::super::vault_decline(&context, &owner, Id::new(), "decline".to_owned(), request)
            .await
            .unwrap();
    assert_eq!(declined.result["request"], json!(request));
    assert_eq!(declined.result["run"], json!(run));
    assert_eq!(declined.queued, vec![bot]);
    let kinds: Vec<_> = declined.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![EventKind::VaultDeclined],
        "the decline ends the card only; the Run answers its own call"
    );
    {
        let state = space.plane.state.read().unwrap();
        let resumed = state.runs.get(&run).expect("the resumed run");
        assert_eq!(resumed.status, neha_record::state::RunStatus::Running);
        assert_eq!(resumed.vault_request, None);
        assert!(state.vault.is_empty());
    }
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .declined
    );
    // A second answer conflicts, and a saved entry never appears.
    let conflict = refused(
        super::super::vault_decline(
            &context,
            &owner,
            Id::new(),
            "decline-again".to_owned(),
            request,
        )
        .await,
    );
    assert_eq!(conflict.code(), ErrorCode::Conflict);
    assert_eq!(vault_value(&space, request).await, None);
}

#[tokio::test]
async fn a_vault_listing_for_one_chat_keeps_the_answered_requests() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    // One card is saved, and another is declined: neither waits any more.
    let saved = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    vault_submit(
        &context,
        &owner,
        Id::new(),
        "submit".to_owned(),
        saved,
        "sk-live-value".to_owned(),
    )
    .await
    .unwrap();
    let declined = vault_request(&space, owner.clone(), bot, chat, run, "other-key", None).await;
    super::super::vault_decline(
        &context.vault_env(),
        &owner,
        Id::new(),
        "decline".to_owned(),
        declined,
    )
    .await
    .unwrap();

    // Without a Chat the list holds only what still waits: nothing here.
    let pending_list = list(&space, owner.id, None).await;
    assert_eq!(pending_list["requests"], json!([]));
    assert_eq!(pending_list["entries"].as_array().unwrap().len(), 1);

    // The Chat keeps both Cards and reads what became of each, oldest
    // first.
    let listed = list(&space, owner.id, Some(chat)).await;
    assert_eq!(
        listed["entries"].as_array().unwrap().len(),
        1,
        "the entries stay in both answers"
    );
    let requests = listed["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["request"], json!(saved));
    assert_eq!(requests[0]["saved"], json!(true));
    assert_eq!(requests[0]["declined"], json!(false));
    assert_eq!(requests[1]["request"], json!(declined));
    assert_eq!(requests[1]["saved"], json!(false));
    assert_eq!(requests[1]["declined"], json!(true));
    assert!(
        requests
            .iter()
            .all(|request| request.get("value").is_none()),
        "a listing never carries a value"
    );

    // Another User reads no card of a Chat they do not act in.
    let stranger = account(false);
    let listed = list(&space, stranger.id, Some(chat)).await;
    assert_eq!(listed["requests"], json!([]));
    assert_eq!(listed["entries"], json!([]));
}

#[tokio::test]
async fn a_vault_listing_flags_entries_whose_value_does_not_open() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let readable = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-readable-value"),
        )
        .await
        .unwrap(),
    );
    let missing = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_named("gone-key", "sk-gone-value"),
        )
        .await
        .unwrap(),
    );
    let corrupt = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_named("bad-key", "sk-corrupt-value"),
        )
        .await
        .unwrap(),
    );
    delete_vault_value(&space, missing).await;
    corrupt_vault_value(&space, corrupt).await;
    // A record written before generations existed names no generation and
    // has no imported SQLite row.
    let legacy = Id::new();
    space.plane.state.write().unwrap().vault.push(VaultView {
        entry: legacy,
        owner: owner.id,
        kind: VaultKind::Secret,
        name: "legacy-key".to_owned(),
        label: "Legacy key".to_owned(),
        hint: "Use it.".to_owned(),
        bots: VaultBots::All,
        template: None,
        schema: None,
        values: None,
        ephemeral_run: None,
        sealed: None,
        seq: Seq::ZERO,
    });

    let listed = list(&space, owner.id, None).await;
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4, "every entry is listed, readable or not");
    let flag = |entry: Id| {
        entries
            .iter()
            .find(|listed| listed["entry"] == json!(entry))
            .expect("the entry is listed")["readable"]
            .clone()
    };
    assert_eq!(flag(readable), json!(true));
    assert_eq!(flag(missing), json!(false));
    assert_eq!(flag(corrupt), json!(false));
    assert_eq!(flag(legacy), json!(false));
    let answer = serde_json::to_string(&listed).unwrap();
    assert!(
        !answer.contains("sk-readable-value")
            && !answer.contains("sk-gone-value")
            && !answer.contains("sk-corrupt-value"),
        "a listing never carries a value: {answer}"
    );
    assert!(
        !answer.contains("readable_reason") && !answer.contains("\"reason\""),
        "the flag is the whole signal: {answer}"
    );
}

#[tokio::test]
async fn a_vault_listing_retries_a_generation_a_replacement_rotated() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let saved = super::super::vault_set(
        &context.vault_env(),
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-old-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    let captured = vault_sealed(&space, entry).expect("the saved generation");
    // The listing captures the entry, then a replacement commits before
    // the batch query and the probe. The probe must re-read the projection
    // instead of accepting or rejecting the first row it happens to see.
    let pending_requests = space
        .plane
        .store
        .reader()
        .pending_vault_requests(None, None, false)
        .await
        .unwrap();
    let listing = super::super::vault_listing(
        &space.plane.state.read().unwrap(),
        owner.id,
        None,
        &pending_requests,
    );
    let listed_entry = &listing.entries[0];
    vault_replace(
        &context,
        &owner,
        Id::new(),
        "replace".to_owned(),
        entry,
        "sk-new-value".to_owned(),
    )
    .await
    .unwrap();
    assert_ne!(vault_sealed(&space, entry), Some(captured));
    let mut values = space
        .plane
        .store
        .backend()
        .vault_values_for(&[listed_entry.entry])
        .await
        .unwrap();
    let readable = super::super::vault_entry_readable(
        space.plane.store.backend(),
        space.plane.secrets.as_ref(),
        &space.plane.state,
        listed_entry.entry,
        listed_entry.owner,
        listed_entry.sealed,
        None,
        &mut values,
    )
    .await;
    assert!(
        readable,
        "the listing reports the generation the record names now"
    );
}

#[tokio::test]
async fn a_vault_listing_reports_the_last_use() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-used-value"),
        )
        .await
        .unwrap(),
    );
    let bot_name = space.plane.state.read().unwrap().bots[&bot].name.clone();

    // A fresh entry was never used.
    let listed = list(&space, owner.id, None).await;
    assert_eq!(listed["entries"][0]["last_used"], Value::Null);

    record_vault_use(&space, owner.id, bot, entry).await;
    let used_at = {
        let page = space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap();
        page.events
            .iter()
            .find(|event| event.kind == EventKind::VaultUsed)
            .expect("the use is recorded")
            .at
    };
    let listed = list(&space, owner.id, None).await;
    let last_used = &listed["entries"][0]["last_used"];
    assert_eq!(last_used["at"], json!(used_at), "the event's timestamp");
    assert_eq!(last_used["bot"], json!(bot));
    assert_eq!(last_used["bot_name"], json!(bot_name));
    assert_eq!(
        last_used.as_object().map(|used| used.len()),
        Some(3),
        "a use shows its time, Bot, and Bot name only: {last_used}"
    );

    // The listing still carries no value, generation, or Computer.
    let entry_json = &listed["entries"][0];
    assert!(entry_json.get("sealed").is_none());
    assert!(entry_json.get("generation").is_none());
    assert!(entry_json.get("computer").is_none());
    let answer = serde_json::to_string(&listed).unwrap();
    assert!(!answer.contains("sk-used-value"), "{answer}");
    assert!(!answer.contains("sealed"), "{answer}");
    assert!(!answer.contains("generation"), "{answer}");
    assert!(!answer.contains("computer"), "{answer}");
}

#[tokio::test]
async fn a_vault_listing_names_a_bot_only_while_it_exists() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-used-value"),
        )
        .await
        .unwrap(),
    );
    let bot_name = space.plane.state.read().unwrap().bots[&bot].name.clone();
    record_vault_use(&space, owner.id, bot, entry).await;
    assert_eq!(
        list(&space, owner.id, None).await["entries"][0]["last_used"]["bot_name"],
        json!(bot_name)
    );

    // A Bot the projection no longer holds leaves the name null; the use
    // still names the Bot it was.
    space.plane.state.write().unwrap().bots.remove(&bot);
    let last_used = list(&space, owner.id, None).await["entries"][0]["last_used"].clone();
    assert_eq!(last_used["bot"], json!(bot));
    assert_eq!(last_used["bot_name"], Value::Null);
}

#[tokio::test]
async fn a_vault_last_use_survives_a_replay() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-used-value"),
        )
        .await
        .unwrap(),
    );
    record_vault_use(&space, owner.id, bot, entry).await;
    let expected = {
        let page = space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap();
        let used = page
            .events
            .iter()
            .find(|event| event.kind == EventKind::VaultUsed)
            .expect("the use is recorded");
        (used.at, bot)
    };

    // A replay derives the same state from the record: the use is not a
    // record event of its own, the projection rebuilds it.
    let mut replayed = neha_record::state::ReplayState::default();
    space
        .plane
        .store
        .backend()
        .replay(&mut replayed)
        .await
        .unwrap();

    assert_eq!(replayed.vault_last_use(entry), Some(expected));
}

#[tokio::test]
async fn a_vault_at_its_entry_limit_refuses_another_one() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    {
        let mut state = space.plane.state.write().unwrap();
        for index in 0..MAX_VAULT_ENTRIES {
            state.vault.push(VaultView {
                entry: Id::new(),
                owner: owner.id,
                kind: VaultKind::Secret,
                name: format!("entry-{index}"),
                label: "Entry".to_owned(),
                hint: "A hint.".to_owned(),
                bots: VaultBots::All,
                template: None,
                schema: None,
                values: None,
                ephemeral_run: None,
                sealed: None,
                seq: Seq::from_i64(1).unwrap(),
            });
        }
    }
    let context = space.context();
    let context = context.vault_env();
    let error = refused(
        super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk"),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(
        space.plane.state.read().unwrap().vault_count(owner.id),
        MAX_VAULT_ENTRIES
    );
}

#[tokio::test]
async fn a_vault_submit_at_the_entry_limit_creates_nothing() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    // The owner's Vault fills while the card waits. The save counts the
    // entries under the write lock, so it is refused before anything is
    // sealed, and the card stays for the User to answer again.
    let last = space.plane.store.last_seq().await.unwrap();
    {
        let mut state = space.plane.state.write().unwrap();
        for index in 0..MAX_VAULT_ENTRIES {
            state.vault.push(VaultView {
                entry: Id::new(),
                owner: owner.id,
                kind: VaultKind::Secret,
                name: format!("entry-{index}"),
                label: "Entry".to_owned(),
                hint: "A hint.".to_owned(),
                bots: VaultBots::All,
                template: None,
                schema: None,
                values: None,
                ephemeral_run: None,
                sealed: None,
                seq: Seq::from_i64(1).unwrap(),
            });
        }
    }
    let context = space.context();
    let error = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit-at-limit".to_owned(),
            request,
            "sk-live-value".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(vault_value(&space, request).await, None);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        last,
        "a refused save writes nothing"
    );
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .pending(),
        "the card stays"
    );
    let state = space.plane.state.read().unwrap();
    assert_eq!(
        state.runs[&run].status,
        neha_record::state::RunStatus::Waiting
    );
    assert_eq!(state.vault_count(owner.id), MAX_VAULT_ENTRIES);
}

#[tokio::test]
async fn a_second_request_for_a_held_name_replaces_it() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    // The owner saves an entry directly, then a Bot asks for the same name
    // and names the entry it replaces.
    let first = super::super::vault_set(
        &context.vault_env(),
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("first-value"),
    )
    .await
    .unwrap();
    let first_entry = answered_entry(&first);
    let request = vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        Some(first_entry),
    )
    .await;
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .replace,
        Some(first_entry)
    );
    let submitted = vault_submit(
        &context,
        &owner,
        Id::new(),
        "submit".to_owned(),
        request,
        "second-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(
        submitted.result["entry"],
        json!(first_entry),
        "the existing entry is upgraded in place"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            state.vault_entry(first_entry).is_some(),
            "the entry keeps its identifier and name"
        );
        assert_eq!(state.vault_count(owner.id), 1);
    }
    assert_eq!(
        vault_value(&space, first_entry).await.as_deref(),
        Some("second-value"),
        "the upgraded entry holds the new value"
    );
}

#[tokio::test]
async fn a_card_whose_entry_changed_conflicts_instead_of_writing_an_impossible_save() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let first = super::super::vault_set(
        &context.vault_env(),
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("first-value"),
    )
    .await
    .unwrap();
    let first_entry = answered_entry(&first);
    let request = vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        Some(first_entry),
    )
    .await;
    // The User removes the entry the card names before answering.
    super::super::vault_remove(
        &context.vault_env(),
        &owner,
        Id::new(),
        "remove".to_owned(),
        first_entry,
    )
    .await
    .unwrap();
    let cursor = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit".to_owned(),
            request,
            "second-value".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "a refused save writes nothing"
    );
    assert_eq!(vault_value(&space, request).await, None);
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .pending()
    );

    // A run that stopped waiting takes no entry from the card either.
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    space
        .record(
            Id::new(),
            "run-finished",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "failed", "error": "stopped"}),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let context = space.context();
    let error = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit".to_owned(),
            request,
            "sk-live-value".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(vault_value(&space, request).await, None);
    assert!(space.plane.state.read().unwrap().vault.is_empty());
}

#[tokio::test]
async fn a_vault_entry_owner_edits_the_metadata_the_user_reads() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-live-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);

    // One field at a time: the others keep what the entry recorded.
    let command = Id::new();
    let fingerprint = "update".to_owned();
    let updated = super::super::vault_update(
        &context,
        &owner,
        command,
        fingerprint.clone(),
        VaultUpdate {
            entry,
            label: Some("Production key".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.result["entry"], json!(entry));
    assert_eq!(updated.result["user"], json!(owner.id));
    assert_eq!(updated.events.len(), 1);
    assert_eq!(updated.events[0].kind, EventKind::VaultUpdated);
    assert_eq!(updated.events[0].author, Author::User(owner.id));
    assert_eq!(updated.events[0].acting, None);
    assert_eq!(updated.events[0].data["value_replaced"], json!(false));
    assert_eq!(
        updated.events[0].data["hint"],
        json!("Use it to call the site."),
        "an absent hint keeps the recorded one"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the edited entry");
        assert_eq!(view.label, "Production key");
        assert_eq!(view.hint, "Use it to call the site.");
        assert_eq!(view.name, "site-api-key", "the name never changes");
        assert_eq!(view.kind, VaultKind::Secret, "the kind never changes");
        assert_eq!(view.bots, VaultBots::All);
        assert_eq!(view.owner, owner.id);
        assert_eq!(view.seq, updated.events[0].seq);
    }
    // The list the Settings page reads carries the new text.
    let listed = list(&space, owner.id, None).await;
    assert_eq!(listed["entries"][0]["label"], json!("Production key"));
    assert_eq!(
        listed["entries"][0]["hint"],
        json!("Use it to call the site.")
    );

    // A retry replays the recorded answer and changes nothing.
    let replay = super::super::vault_update(
        &context,
        &owner,
        command,
        fingerprint,
        VaultUpdate {
            entry,
            label: Some("Production key".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(replay.result, updated.result);
    assert!(replay.events.is_empty());

    // The hint and the Bots change the same way; the label stays.
    let hint_and_bots = super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "update-bots".to_owned(),
        VaultUpdate {
            entry,
            label: None,
            hint: Some("Use it for deploys.".to_owned()),
            bots: Some(VaultBots::Chosen(vec![bot])),
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        hint_and_bots.events[0].data["label"],
        json!("Production key"),
        "an absent label keeps the recorded one"
    );
    assert_eq!(
        hint_and_bots.events[0].data["bots"],
        json!({"chosen": [bot]})
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the edited entry");
        assert_eq!(view.label, "Production key");
        assert_eq!(view.hint, "Use it for deploys.");
        assert_eq!(
            state.usable_vault_entries(owner.id, bot, None).len(),
            1,
            "the next action reads the new Bots"
        );
    }
}

#[tokio::test]
async fn a_vault_update_refuses_a_stale_bots_snapshot() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-live-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);

    // This caller read the entry while every Bot could use it, then another
    // writer narrowed the list.
    let stale = VaultBots::All;
    super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "narrow-bots".to_owned(),
        VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::Chosen(vec![bot])),
            values: None,
            expected_bots: Some(stale.clone()),
        },
    )
    .await
    .unwrap();
    let cursor = space.plane.store.last_seq().await.unwrap();

    // A write based on the stale list is refused, records no event, and keeps
    // the label the refusal would have changed.
    let refused = refused(
        super::super::vault_update(
            &context,
            &owner,
            Id::new(),
            "stale-update".to_owned(),
            VaultUpdate {
                entry,
                label: Some("Production key".to_owned()),
                hint: None,
                bots: None,
                values: None,
                expected_bots: Some(stale),
            },
        )
        .await,
    );
    assert_eq!(refused.code(), ErrorCode::Conflict);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "a stale write records no event"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the unchanged entry");
        assert_eq!(view.label, "Site API key", "a stale write keeps the label");
        assert_eq!(view.bots, VaultBots::Chosen(vec![bot]));
    }

    // The list this caller read is accepted.
    let matching = super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "matching-update".to_owned(),
        VaultUpdate {
            entry,
            label: Some("Production key".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: Some(VaultBots::Chosen(vec![bot])),
        },
    )
    .await
    .unwrap();
    assert_eq!(matching.events.len(), 1);
    assert_eq!(matching.events[0].data["label"], json!("Production key"));
    assert_eq!(matching.events[0].data["bots"], json!({"chosen": [bot]}));

    // A caller that names no snapshot keeps working.
    let legacy = super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "legacy-update".to_owned(),
        VaultUpdate {
            entry,
            label: None,
            hint: Some("Use it for deploys.".to_owned()),
            bots: None,
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(legacy.events[0].data["hint"], json!("Use it for deploys."));
    assert_eq!(legacy.events[0].data["bots"], json!({"chosen": [bot]}));
}

#[tokio::test]
async fn a_vault_update_is_its_owners_and_takes_only_real_bots() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-live-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    let stranger = account(false);
    let cursor = space.plane.store.last_seq().await.unwrap();

    // Neither an entry that does not exist nor another User's entry is
    // the caller's to edit: both answer as absent.
    let unknown = refused(
        super::super::vault_update(
            &context,
            &owner,
            Id::new(),
            "update".to_owned(),
            VaultUpdate {
                entry: Id::new(),
                label: Some("Nowhere".to_owned()),
                hint: None,
                bots: None,
                values: None,
                expected_bots: None,
            },
        )
        .await,
    );
    assert_eq!(unknown.code(), ErrorCode::NotFound);
    let not_owned = refused(
        super::super::vault_update(
            &context,
            &stranger,
            Id::new(),
            "update".to_owned(),
            VaultUpdate {
                entry,
                label: Some("Stolen".to_owned()),
                hint: None,
                bots: None,
                values: None,
                expected_bots: None,
            },
        )
        .await,
    );
    assert_eq!(not_owned.code(), ErrorCode::NotFound);

    // An update that names no field is refused, not recorded as a no-op.
    let empty = refused(
        super::super::vault_update(
            &context,
            &owner,
            Id::new(),
            "update".to_owned(),
            VaultUpdate {
                entry,
                label: None,
                hint: None,
                bots: None,
                values: None,
                expected_bots: None,
            },
        )
        .await,
    );
    assert_eq!(empty.code(), ErrorCode::InvalidArgument);

    // A list of Bots must name Bot the Space has, and its refusal names
    // the id so the caller can fix it.
    let missing = Id::new();
    let no_such_bot = refused(
        super::super::vault_update(
            &context,
            &owner,
            Id::new(),
            "update".to_owned(),
            VaultUpdate {
                entry,
                label: None,
                hint: None,
                bots: Some(VaultBots::Chosen(vec![missing])),
                values: None,
                expected_bots: None,
            },
        )
        .await,
    );
    assert_eq!(no_such_bot.code(), ErrorCode::InvalidArgument);

    // The label and the hint keep their own shape rule.
    let bad_label = refused(
        super::super::vault_update(
            &context,
            &owner,
            Id::new(),
            "update".to_owned(),
            VaultUpdate {
                entry,
                label: Some("   ".to_owned()),
                hint: None,
                bots: None,
                values: None,
                expected_bots: None,
            },
        )
        .await,
    );
    assert_eq!(bad_label.code(), ErrorCode::InvalidArgument);

    // Nothing was written and the entry kept what it read.
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    let state = space.plane.state.read().unwrap();
    let view = state.vault_entry(entry).expect("the unchanged entry");
    assert_eq!(view.label, "Site API key");
    assert_eq!(view.hint, "Use it to call the site.");
    assert_eq!(view.bots, VaultBots::All);
}

#[tokio::test]
async fn a_vault_replace_seals_a_new_value_and_records_only_that_it_changed() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let saved = super::super::vault_set(
        &context.vault_env(),
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-old-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    let previous = vault_sealed(&space, entry).expect("the saved generation");
    let command = Id::new();
    let fingerprint = "replace".to_owned();

    let replaced = vault_replace(
        &context,
        &owner,
        command,
        fingerprint.clone(),
        entry,
        "sk-new-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(replaced.result["entry"], json!(entry));
    assert_eq!(replaced.result["user"], json!(owner.id));
    assert!(replaced.queued.is_empty());
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("sk-new-value"),
        "the new value is sealed"
    );
    assert_eq!(replaced.events.len(), 1);
    assert_eq!(replaced.events[0].kind, EventKind::VaultUpdated);
    assert_eq!(replaced.events[0].author, Author::User(owner.id));
    assert_eq!(replaced.events[0].data["value_replaced"], json!(true));
    assert_eq!(
        replaced.events[0].data["label"],
        json!("Site API key"),
        "the event keeps the metadata the entry reads"
    );
    assert_eq!(replaced.events[0].data["bots"], json!("all"));
    let sealed = vault_sealed(&space, entry).expect("the replacement generation");
    assert_ne!(
        sealed, previous,
        "the replacement activates a new generation"
    );
    assert_eq!(replaced.events[0].data["sealed"], json!(sealed));
    assert_eq!(
        vault_row_count(&space, entry).await,
        1,
        "the replacement keeps exactly one current row"
    );
    let event_json = serde_json::to_string(&replaced.events).unwrap();
    assert!(
        !event_json.contains("sk-new-value") && !event_json.contains("sk-old-value"),
        "no Vault event carries a value"
    );
    assert!(
        !serde_json::to_string(&replaced.result)
            .unwrap()
            .contains("sk-new-value"),
        "no command result carries the value"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.vault_entry(entry).expect("the entry").seq,
            replaced.events[0].seq,
            "the replacement moves the entry's cursor"
        );
    }

    // A retry replays the recorded answer and seals nothing again.
    let replay = vault_replace(
        &context,
        &owner,
        command,
        fingerprint,
        entry,
        "sk-new-value".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(replay.result, replaced.result);
    assert!(replay.events.is_empty());
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("sk-new-value")
    );

    // Only the owner replaces, and only with a value of the accepted
    // shape; neither refusal reads or writes the value.
    let stranger = account(false);
    let not_owned = refused(
        vault_replace(
            &context,
            &stranger,
            Id::new(),
            "replace".to_owned(),
            entry,
            "sk-other-value".to_owned(),
        )
        .await,
    );
    assert_eq!(not_owned.code(), ErrorCode::NotFound);
    let bad_value = refused(
        vault_replace(
            &context,
            &owner,
            Id::new(),
            "replace".to_owned(),
            entry,
            "two\nlines".to_owned(),
        )
        .await,
    );
    assert_eq!(bad_value.code(), ErrorCode::InvalidArgument);
    assert!(
        !bad_value.to_string().contains("two"),
        "a refusal never carries the value"
    );
    let unknown = refused(
        vault_replace(
            &context,
            &owner,
            Id::new(),
            "replace".to_owned(),
            Id::new(),
            "sk-other-value".to_owned(),
        )
        .await,
    );
    assert_eq!(unknown.code(), ErrorCode::NotFound);
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("sk-new-value")
    );
}

#[tokio::test]
async fn a_metadata_edit_keeps_the_sealed_generation() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-old-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    let sealed = vault_sealed(&space, entry).expect("the saved generation");

    super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "update".to_owned(),
        VaultUpdate {
            entry,
            label: Some("Production key".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(
        vault_sealed(&space, entry),
        Some(sealed),
        "an edit of the metadata names no bytes and keeps the active one"
    );
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("sk-old-value"),
        "the value is still delivered through the same generation"
    );
    assert_eq!(vault_row_count(&space, entry).await, 1);
}

#[tokio::test]
async fn an_unreadable_value_is_left_out_of_the_delivery() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    // One healthy entry, one whose named generation is missing (a crash
    // before the write became durable, or damage), and one whose sealed
    // bytes do not open: only the healthy one is delivered.
    let healthy = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-healthy-value"),
        )
        .await
        .unwrap(),
    );
    let missing = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_named("gone-key", "sk-gone-value"),
        )
        .await
        .unwrap(),
    );
    let corrupt = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_named("bad-key", "sk-corrupt-value"),
        )
        .await
        .unwrap(),
    );
    delete_vault_value(&space, missing).await;
    corrupt_vault_value(&space, corrupt).await;

    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        None,
    )
    .await
    .unwrap();

    assert_eq!(environment.len(), 1, "only the readable entry is delivered");
    assert_eq!(environment[0].entry, healthy);
    assert_eq!(environment[0].variables[0].0, "SITE_API_KEY");
    assert_eq!(environment[0].values[0], "sk-healthy-value");
    let mut named: Vec<Id> = unreadable.iter().map(|secret| secret.entry).collect();
    named.sort();
    let mut expected = vec![missing, corrupt];
    expected.sort();
    assert_eq!(named, expected, "the unreadable entries are listed");
    let names: Vec<&str> = unreadable
        .iter()
        .map(|secret| secret.name.as_str())
        .collect();
    assert!(names.contains(&"gone-key") && names.contains(&"bad-key"));
    assert!(
        !names.iter().any(|name| name.contains("sk-")),
        "only metadata names, never values: {names:?}"
    );
}

/// Asserts one Model-facing text carries no Vault diagnosis.
///
/// The withheld note is neutral by contract: a Bot must not learn that a
/// Vault entry exists, what it is named, or why its output went missing.
fn assert_no_vault_diagnosis(text: &str, entry_name: &str, value: &str) {
    let lowered = text.to_lowercase();
    assert!(!text.contains(value), "the value is in {text:?}");
    assert!(!text.contains(entry_name), "the entry name is in {text:?}");
    assert!(
        !lowered.contains("vault"),
        "a Vault diagnosis is in {text:?}"
    );
    assert!(
        !lowered.contains("could not be read"),
        "a read diagnosis is in {text:?}"
    );
}

#[tokio::test]
async fn a_foreign_caller_cannot_tell_a_recorded_vault_value_from_a_guess() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let saved = super::super::vault_set(
        &context.vault_env(),
        &owner,
        Id::new(),
        "set".to_owned(),
        secret_set("sk-live-value"),
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    let recorded_value = "sk-recorded-replacement";
    let command = Id::new();
    let recorded = super::super::execute(
        &context,
        &owner,
        &session,
        command,
        CommandCall::VaultReplace {
            entry,
            value: Some(recorded_value.to_owned().into()),
            secrets: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(recorded.result["entry"], json!(entry));
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some(recorded_value)
    );

    // A second User of the Space reuses the recorded command id. Whether
    // their payload matches the recorded value or guesses wrong, the owner
    // refusal is the same and reveals no fingerprint match.
    let foreign = Account {
        id: Id::new(),
        display_name: "Eve".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    space
        .record(
            Id::new(),
            "joined",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(foreign.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let matching = refused(
        super::super::execute(
            &context,
            &foreign,
            &session,
            command,
            CommandCall::VaultReplace {
                entry,
                value: Some(recorded_value.to_owned().into()),
                secrets: None,
            },
        )
        .await,
    );
    let guessing = refused(
        super::super::execute(
            &context,
            &foreign,
            &session,
            command,
            CommandCall::VaultReplace {
                entry,
                value: Some("sk-a-wrong-guess".to_owned().into()),
                secrets: None,
            },
        )
        .await,
    );
    assert_eq!(matching.code(), ErrorCode::Forbidden);
    assert_eq!(
        matching.code(),
        guessing.code(),
        "a foreign caller cannot tell a matching payload from a guess"
    );
    assert_eq!(
        matching.to_string(),
        guessing.to_string(),
        "the two refusals read the same"
    );

    // The owner's retry replays what it recorded, and the value stays.
    let replay = super::super::execute(
        &context,
        &owner,
        &session,
        command,
        CommandCall::VaultReplace {
            entry,
            value: Some(recorded_value.to_owned().into()),
            secrets: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(replay.result, recorded.result);
    assert!(replay.events.is_empty());
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some(recorded_value)
    );
}

// ---- Vault credentials ----

async fn delete_vault_value(space: &TestSpace, entry: Id) {
    let mut connection =
        sqlx::SqliteConnection::connect(space.home.db_path().to_string_lossy().as_ref())
            .await
            .unwrap();
    sqlx::query("DELETE FROM vault_values WHERE entry = ?")
        .bind(entry.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
}

/// Applies one User and one saved Vault entry of kind secret.
fn save_vault_entry(
    state: &mut State,
    seq: i64,
    entry: Id,
    owner: Id,
    name: &str,
    bots: serde_json::Value,
) {
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            Some(owner),
            json!({
                "entry": entry,
                "owner": owner,
                "kind": "secret",
                "name": name,
                "label": "Deploy key",
                "hint": "Push the release",
                "bots": bots,
                "request": null,
                "replaced": null,
            }),
            seq,
        ))
        .expect("the fabricated Vault entry applies");
}

/// Applies a run whose first step listed the Vault and then asked for a
/// credential the acting User saved.
fn vault_resume_state(
    requested_call: &str,
    requested_index: u32,
    saved: bool,
) -> (
    neha_record::state::ReplayState,
    neha_record::state::RunView,
    Id,
) {
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let request = Id::new();
    let bot_author = Author::Bot(bot);
    let calls = json!([
        {"call": "call-1", "tool": "list_credentials", "arguments": {}, "refused": null},
        {"call": "call-2", "tool": "request_credential",
         "arguments": {
             "label": "Deploy key",
             "purpose": "Push the release",
             "kind": "secret",
             "name": "site-api-key",
         },
         "refused": null},
    ]);
    let mut events = vec![
        event(
            EventKind::UserJoined,
            Author::User(owner),
            None,
            json!({"display_name": "Ada", "is_admin": true}),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            None,
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            2,
        ),
        event(
            EventKind::BotCreated,
            Author::User(owner),
            None,
            json!({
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
            Author::User(owner),
            None,
            json!({"chat": chat, "owner": owner, "bot": bot}),
            4,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(owner),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            5,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(owner),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            6,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(owner),
            json!({"run": run, "step": 1, "content": null, "calls": calls, "usage": null}),
            7,
        ),
        event(
            EventKind::VaultAnswered,
            bot_author,
            Some(owner),
            json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "The Vault holds no entry you may use.",
            }),
            8,
        ),
        event(
            EventKind::VaultRequested,
            bot_author,
            Some(owner),
            json!({
                "request": request,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": requested_index,
                "call": requested_call,
                "kind": "secret",
                "name": "site-api-key",
                "label": "Deploy key",
                "purpose": "Push the release",
                "replace": null,
            }),
            9,
        ),
    ];
    if saved {
        events.push(event(
            EventKind::VaultSaved,
            Author::User(owner),
            Some(owner),
            json!({
                "entry": request,
                "owner": owner,
                "kind": "secret",
                "name": "site-api-key",
                "label": "Deploy key",
                "hint": "Push the release",
                "bots": "all",
                "request": request,
                "replaced": null,
            }),
            10,
        ));
    }
    let mut state = neha_record::state::ReplayState::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    let run = state.runs.get(&run).expect("the run").clone();

    (state, run, request)
}

#[test]
fn a_resume_after_a_saved_credential_request_starts_at_the_vault_call() {
    let (state, run, _request) = vault_resume_state("call-2", 1, true);
    let (messages, _history_cursors, resume, usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the saved request resumes");

    assert_eq!(resume.step, 1);
    assert_eq!(resume.from, 1);
    assert_eq!(
        resume.approved_action, None,
        "a credential request approves no action"
    );
    assert_eq!(resume.calls.len(), 2);
    assert_eq!(resume.calls[1].tool, "request_credential");
    assert_eq!(usage, neha::usage::Usage::default());
    assert_eq!(messages.len(), 1, "the listed answer ends the history");
    assert_eq!(
        messages[0].content.as_deref(),
        Some("The Vault holds no entry you may use.")
    );
}

#[test]
fn a_credential_request_that_names_another_call_cannot_resume() {
    // The request's index points at the list call, and its call does not
    // name the request tool: either mismatch refuses the resume.
    for (call, index) in [("call-2", 0), ("call-1", 1)] {
        let (state, run, _request) = vault_resume_state(call, index, true);
        let error = prepare_resume_replay(
            &state,
            &run,
            &McpCatalog::default(),
            &std::collections::HashMap::new(),
        )
        .expect_err("a request that does not name its call cannot resume");
        assert_eq!(error.code(), ErrorCode::Internal, "{call} {index}");
    }
}

#[test]
fn a_recovery_after_a_vault_answer_continues_past_it() {
    let first_calls = json!([
        {"call": "call-0", "tool": "read_file", "arguments": {"path": "a"}, "refused": null},
    ]);
    let first_actions = [(Id::new(), "read_file", json!({"path": "a"}))];
    let calls = json!([
        {"call": "call-1", "tool": "list_credentials", "arguments": {}, "refused": null},
        {"call": "call-2", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
    ]);
    // Without an answer the step continues at the Vault call.
    let (state, run) = recovering_state(
        first_calls.clone(),
        &first_actions,
        Some((calls.clone(), Vec::new())),
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.resume.expect("the step resumes").from, 0);

    // The recorded answer proves the call finished; the step continues at
    // the call after it.
    let (mut state, run) = recovering_state(first_calls, &first_actions, Some((calls, Vec::new())));
    state
        .apply(&event(
            EventKind::VaultAnswered,
            Author::Bot(run.bot),
            Some(run.acting),
            json!({
                "run": run.id,
                "step": 2,
                "call": "call-1",
                "answer": "The Vault holds no entry you may use.",
            }),
            100,
        ))
        .expect("the fabricated answer applies");
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.resume.expect("the step resumes").from, 1);
}

#[test]
fn an_old_refused_vault_call_replays_its_failed_action() {
    let first_calls = json!([
        {"call": "call-1", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
    ]);
    let first_actions = [(Id::new(), "shell", json!({"command": "a"}))];
    // Before the Vault tools existed the Model's call was unknown, so the
    // record keeps the refusal and the failed Action the loop ran for it.
    // The next step must consume that Action and replay its result.
    let action = Id::new();
    let calls = json!([
        {"call": "call-2", "tool": "request_credential", "arguments": {"name": "site-api-key"}, "refused": "the tool is not offered"},
        {"call": "call-3", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
    ]);
    let (state, run) = recovering_state(
        first_calls,
        &first_actions,
        Some((
            calls,
            vec![
                (
                    action,
                    "request_credential",
                    json!({"name": "site-api-key"}),
                    true,
                ),
                (Id::new(), "shell", json!({"command": "b"}), true),
            ],
        )),
    );

    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the refused call replays its failed action") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(
        resume.from, 2,
        "both calls have a recorded result, so the step is done"
    );
    assert!(resume.recovered);
    // The step's two prefix results end the history: the historical
    // failure the Model reads, then the shell action's own result.
    let results = &plan.history[plan.history.len() - 2..];
    assert!(
        results[0]
            .content
            .as_deref()
            .is_some_and(|content| content.contains("the tool is not offered")),
        "the historical failure is the result the Model reads: {:?}",
        results[0].content
    );
    assert_eq!(results[1].content.as_deref(), Some("ok"));
}

#[test]
fn a_credential_request_is_checked_against_the_vault() {
    let owner = Id::new();
    let mut state = neha_record::state::ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            None,
            json!({"display_name": "Ada", "is_admin": true}),
            1,
        ))
        .expect("the User applies");
    let entry = Id::new();
    save_vault_entry(&mut state, 2, entry, owner, "site-api-key", json!("all"));

    let bot = Id::new();
    fn request(
        state: &neha_record::state::ReplayState,
        owner: Id,
        bot: Id,
        kind: VaultKind,
        name: &str,
        replace: bool,
    ) -> Result<Option<Id>, String> {
        super::super::plan_credential_request(
            state,
            owner,
            bot,
            kind,
            name,
            "Deploy key",
            "Push the release",
            replace,
            false,
            None,
            None,
            None,
        )
    }
    assert_eq!(
        request(&state, owner, bot, VaultKind::Secret, "new-name", false),
        Ok(None)
    );
    let _refusal = request(&state, owner, bot, VaultKind::Secret, "site-api-key", false)
        .expect_err("an entry the Bot may use needs a replace to ask for a new value");
    assert_eq!(
        request(&state, owner, bot, VaultKind::Secret, "site-api-key", true),
        Ok(Some(entry)),
        "a replace names the entry it replaces"
    );
    // An entry the Bot may not use is a reuse candidate, not a refusal: the
    // card offers it to the User to authorize or to save beside it, and names
    // no replacement.
    state
        .vault
        .iter_mut()
        .find(|view| view.entry == entry)
        .expect("the saved entry")
        .bots = VaultBots::Chosen(Vec::new());
    assert_eq!(
        request(&state, owner, bot, VaultKind::Secret, "site-api-key", false),
        Ok(None),
        "an entry the Bot may not use is offered to the User, not replaced"
    );
    assert!(
        request(&state, owner, bot, VaultKind::Secret, "Bad Name", false).is_err(),
        "the name alphabet is checked"
    );
    assert!(
        request(&state, owner, bot, VaultKind::Secret, "path", false).is_err(),
        "a name that derives a reserved variable cannot be delivered"
    );
    assert!(
        request(&state, owner, bot, VaultKind::Login, "other-name", false).is_err(),
        "only a usable kind can be asked for"
    );
    // An ephemeral_only request never collides with a persistent entry of the
    // same name, and cannot request replacement.
    state
        .vault
        .iter_mut()
        .find(|view| view.entry == entry)
        .expect("the saved entry")
        .bots = VaultBots::All;
    assert_eq!(
        super::super::plan_credential_request(
            &state,
            owner,
            bot,
            VaultKind::Secret,
            "site-api-key",
            "Verification code",
            "Enter the code",
            false,
            true,
            None,
            None,
            None,
        ),
        Ok(None),
        "ephemeral_only skips persistent name collisions"
    );
    assert!(
        super::super::plan_credential_request(
            &state,
            owner,
            bot,
            VaultKind::Secret,
            "site-api-key",
            "Verification code",
            "Enter the code",
            true,
            true,
            None,
            None,
            None,
        )
        .is_err(),
        "ephemeral_only refuses replace"
    );
}

/// Runs the run's own redaction rule over one text, without a run token.
fn scrubbed_values(text: &str, values: &[String]) -> String {
    super::super::Scrubbed::new(None, values).text(text)
}

#[test]
fn the_scrubber_replaces_every_form_of_a_vault_value() {
    use base64::Engine as _;

    let value = "sk-live-abcd/ef+gh";
    assert_eq!(
        scrubbed_values(&format!("output {value} end"), &[value.to_owned()]),
        "output [redacted] end"
    );
    for form in [
        super::super::BASE64_STANDARD.encode(value),
        super::super::BASE64_STANDARD_NO_PAD.encode(value),
        super::super::BASE64_URL_SAFE.encode(value),
        super::super::BASE64_URL_SAFE_NO_PAD.encode(value),
        super::super::percent_encoded(value),
    ] {
        let text = format!("output {form} end");
        assert_eq!(
            scrubbed_values(&text, &[value.to_owned()]),
            "output [redacted] end",
            "the encoded form {form} is redacted"
        );
    }

    // A short value is redacted plainly but never searched for in an
    // encoding: a few bytes of base64 are ordinary text.
    let short = "abc";
    assert_eq!(scrubbed_values("abc", &[short.to_owned()]), "[redacted]");
    let encoded = super::super::BASE64_STANDARD.encode(short);
    assert_eq!(scrubbed_values(&encoded, &[short.to_owned()]), encoded);
}

#[test]
fn the_scrubber_merges_overlapping_matches_in_one_pass() {
    let value = "sk-live-value";
    // The same value listed twice still yields one marker per occurrence,
    // and nothing of the value survives.
    let text = format!("{value} {value} and {value}");
    let output = scrubbed_values(&text, &[value.to_owned(), value.to_owned()]);
    assert_eq!(output, "[redacted] [redacted] and [redacted]");
    assert!(!output.contains("sk-live"), "{output}");

    // A shorter value nested in a longer one is absorbed by it: the whole
    // secret is replaced once, not the inner spelling alone.
    let output = scrubbed_values(value, &["sk-live".to_owned(), value.to_owned()]);
    assert_eq!(output, "[redacted]");
    assert!(!output.contains("value"), "{output}");

    // A short value spelled inside the marker is not replaced again: the
    // output is bounded and the marker is not fed back into the search.
    let short = "act";
    let output = scrubbed_values("act", &[short.to_owned(), short.to_owned()]);
    assert_eq!(output, "[redacted]");
    let output = scrubbed_values("[redacted] act", &[short.to_owned()]);
    assert_eq!(
        output, "[red[redacted]ed] [redacted]",
        "the original is scanned once, so the marker cannot grow"
    );
    assert!(output.len() < 64);

    // The same short value attached to many entries is one form, one span:
    // the work does not multiply with the number of entries.
    let many = vec![short.to_owned(); 1024];
    assert_eq!(super::super::distinct_forms(&many), vec![short.to_owned()]);
    assert_eq!(super::super::redaction_spans("act", &many).len(), 1);
    assert_eq!(scrubbed_values("act", &many), "[redacted]");
}

#[test]
fn the_scrubber_merges_interleaved_matches_in_linear_time() {
    // Two values whose matches alternate. Merging that shifts a tail per
    // match would be quadratic on a legal (8 MiB) MCP answer; one linear
    // sweep keeps it fast.
    let first = "sk-live-value-a";
    let second = "sk-live-value-b";
    let pair = format!("{first}|{second}|");
    let repetitions = 100_000;
    let text = pair.repeat(repetitions);
    let values = vec![first.to_owned(), second.to_owned()];

    let started = std::time::Instant::now();
    let output = scrubbed_values(&text, &values);
    let elapsed = started.elapsed();

    assert_eq!(output, "[redacted]|[redacted]|".repeat(repetitions));
    assert!(!output.contains("sk-live"), "nothing leaks");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "interleaved matches merged in {elapsed:?}"
    );
}

#[test]
fn an_action_result_never_keeps_a_vault_value() {
    use base64::Engine as _;

    let value = "sk-live-value";
    let encoded = super::super::BASE64_STANDARD.encode(value);
    let mut result = neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
        format!("plain {value} and {encoded}"),
    ));
    result.error = Some(format!("the shell printed {value}"));
    let result = super::super::redacted_result(
        result,
        &super::super::Scrubbed::new(Some("run-token"), std::slice::from_ref(&value.to_owned())),
    );

    assert!(!result.output.text.contains(value), "{:?}", result.output);
    assert!(
        !result.output.text.contains(&encoded),
        "{:?}",
        result.output
    );
    assert!(
        !result.error.as_deref().unwrap().contains(value),
        "{:?}",
        result.error
    );
    assert_eq!(
        result.output.text, "plain [redacted] and [redacted]",
        "each form has its own marker"
    );
}

#[test]
fn shell_stdout_is_redacted_before_its_fingerprint_is_recorded() {
    let secret = "sk-live-secret";
    let raw = format!("prefix {secret} suffix");
    let make = || neha_computer::ActionResult {
        status: neha_computer::ActionStatus::Succeeded,
        output: neha_computer::ToolOutput {
            text: raw.clone(),
            truncated: false,
            omitted_bytes: 0,
            shell: Some(Box::new(neha_computer::ShellOutput {
                exit_code: Some(0),
                stdout_sha256: "raw-digest-must-not-survive".to_owned(),
                stdout: raw.clone(),
                stdout_truncated: false,
                stdout_complete: true,
            })),
        },
        error: None,
        usage: Box::new(neha::usage::Usage::default()),
    };
    let scrubbed = super::super::Scrubbed::new(None, &[secret.to_owned()]);
    let first = super::super::redacted_result(make(), &scrubbed);
    let second = super::super::redacted_result(make(), &scrubbed);
    let shell = first.output.shell.as_ref().unwrap();
    assert!(!shell.stdout.contains(secret));
    assert!(!first.output.text.contains(secret));
    assert_eq!(shell.stdout, "prefix [redacted] suffix");
    assert_eq!(
        shell.stdout_sha256,
        second.output.shell.as_ref().unwrap().stdout_sha256
    );
    assert_ne!(shell.stdout_sha256, "raw-digest-must-not-survive");

    let mut incomplete = make();
    incomplete.output.shell.as_mut().unwrap().stdout_complete = false;
    assert!(
        super::super::redacted_result(incomplete, &scrubbed)
            .output
            .shell
            .is_none()
    );
}

/// Saves one Vault entry as a record written before generations existed.
///
/// The record names no generation and has no imported SQLite value, so the
/// entry is deliberately unreadable until it is replaced.
async fn save_legacy_runtime_entry(space: &TestSpace, owner: Id, entry: Id, name: &str) {
    space
        .record(
            Id::new(),
            "vault-legacy-saved",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": entry,
                        "owner": owner,
                        "kind": "secret",
                        "name": name,
                        "label": "Site API key",
                        "hint": "Use it to call the site.",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
}

#[tokio::test]
async fn a_removed_vault_entry_stops_reaching_the_next_action() {
    use neha_computer::ComputerRuntime;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    let value = "sk-live-value";
    save_runtime_entry(&space, owner, entry, "site-api-key", value).await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    // The first action reads the delivered value; the result keeps the
    // marker, and the use is audited.
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "printf '%s' \"$SITE_API_KEY\"".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        result.output.text.contains("[redacted]"),
        "{:?}",
        result.output.text
    );
    assert!(
        !result.output.text.contains(value),
        "{:?}",
        result.output.text
    );

    // The User removes the entry while the run works.
    space
        .record(
            Id::new(),
            "vault-runtime-removed",
            vec![
                EventDraft::new(
                    EventKind::VaultRemoved,
                    Author::User(owner),
                    json!({"entry": entry}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // The next action gets no variable for it, and its result is not
    // scrubbed for a value the run no longer carries.
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: format!("printf '%s|%s' \"${{SITE_API_KEY:-unset}}\" \"{value}\""),
        })
        .await;
    assert!(
        result.output.text.contains(&format!("unset|{value}")),
        "the removed entry's variable and value are gone: {:?}",
        result.output.text
    );

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let uses = page
        .events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .count();
    assert_eq!(
        uses, 1,
        "only the action that carried the entry records a use"
    );
}

#[tokio::test]
async fn an_unreadable_value_is_left_out_of_only_its_action() {
    use neha_computer::ComputerRuntime;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let healthy = Id::new();
    let bad = Id::new();
    save_runtime_entry(&space, owner, healthy, "site-api-key", "sk-live-value").await;
    save_runtime_entry(&space, owner, bad, "other-key", "sk-bad-value").await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    // The sealed value goes bad after the run started: the next action
    // runs with the readable entry, and the bad entry's variable is absent.
    corrupt_vault_value(&space, bad).await;
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "printf '%s|%s' \"$SITE_API_KEY\" \"${OTHER_KEY:-unset}\"".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        result.output.text.contains("[redacted]|unset"),
        "the readable entry arrives and the bad one is absent: {:?}",
        result.output.text
    );
    assert!(
        !result.output.text.contains("sk-live-value")
            && !result.output.text.contains("sk-bad-value"),
        "no value reaches the result: {:?}",
        result.output.text
    );
    assert_eq!(
        space.plane.state.read().unwrap().runs[&run].status,
        neha_record::state::RunStatus::Running,
        "an unreadable entry does not end the run"
    );
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let uses: Vec<_> = page
        .events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .collect();
    assert_eq!(uses.len(), 1, "only the delivered entry records a use");
    assert_eq!(uses[0].data["entry"], json!(healthy));
}

#[tokio::test]
async fn an_action_keeps_its_output_when_no_unreadable_entry_was_delivered() {
    use neha_computer::ComputerRuntime;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let bad = Id::new();
    save_runtime_entry(&space, owner, bad, "site-api-key", "sk-bad-value").await;
    corrupt_vault_value(&space, bad).await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    // This Computer never received the entry, so no output can repeat its
    // value: with no prior use the action's own output stands. The command
    // prints ordinary text and never the fixture's plaintext as a literal.
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "printf '%s' 'ordinary output'".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        result.output.text.contains("ordinary output"),
        "the action's own output stands: {:?}",
        result.output.text
    );
    assert_ne!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_SUCCESS
    );
}

#[tokio::test]
async fn an_action_withholds_output_when_a_delivered_entry_becomes_unreadable() {
    use neha_computer::ComputerRuntime;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let bad = Id::new();
    let healthy = Id::new();
    let value = "sk-live-value";
    save_runtime_entry(&space, owner, bad, "site-api-key", value).await;
    save_runtime_entry(&space, owner, healthy, "other-key", "sk-other-value").await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    // The first action receives both entries and leaves the first value in
    // a file of its workspace; each delivered entry records a use for this
    // Computer.
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "printf '%s' \"$SITE_API_KEY\" > note.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    {
        let uses = space
            .plane
            .store
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .unwrap();
        assert!(uses.contains(&bad));
        assert!(uses.contains(&healthy));
    }
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let uses = page
        .events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .count();
    assert_eq!(uses, 2, "each delivered entry records a use");

    // The first entry goes bad, so the Space cannot name its value any
    // more. The file the earlier action wrote still holds it: the result is
    // withheld whole rather than scrubbed, and the run continues.
    corrupt_vault_value(&space, bad).await;
    let cursor = space.plane.store.last_seq().await.unwrap();
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "cat note.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_SUCCESS,
        "the withheld note is fixed and neutral"
    );
    assert_eq!(result.error, None);
    assert_no_vault_diagnosis(&result.output.text, "site-api-key", value);

    // A failing action after the same prior exposure records the neutral
    // failure too: neither its output nor its error text survives.
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "cat note.txt; false".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Failed);
    assert_eq!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_FAILURE
    );
    assert_eq!(
        result.error.as_deref(),
        Some(neha_bot::run::redaction::VAULT_WITHHELD_FAILURE),
        "the failure text is fixed and neutral"
    );
    assert_no_vault_diagnosis(&result.output.text, "site-api-key", value);
    assert_no_vault_diagnosis(
        result.error.as_deref().expect("the failure text"),
        "site-api-key",
        value,
    );

    // Neither the events the action wrote nor the projection carries the
    // value or a Vault diagnosis.
    let page = space
        .plane
        .store
        .reader()
        .events_from(cursor, 100)
        .await
        .unwrap();
    let recorded = serde_json::to_string(&page.events).unwrap();
    assert!(
        !recorded.contains(value),
        "the value appears nowhere in the record"
    );
    assert!(
        !recorded.contains("site-api-key"),
        "no entry name reaches the record: {recorded}"
    );
    assert!(
        !recorded.contains("could not be read") && !recorded.contains("Vault value"),
        "no Vault diagnosis reaches the record: {recorded}"
    );
    assert!(
        !format!("{:?}", *space.plane.state.read().unwrap()).contains(value),
        "the projection never holds a value"
    );
}

#[tokio::test]
async fn a_shared_computer_redacts_the_value_another_bot_was_delivered() {
    use neha_computer::ComputerRuntime;

    let (space, owner, bot_a, chat_a, run_a) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let (bot_b, chat_b, run_b) = add_bot_to_fixture_computer(&space, owner).await;
    let a_entry = Id::new();
    let a_value = "sk-live-value";
    save_runtime_entry(&space, owner, a_entry, "site-api-key", a_value).await;
    // Bot B has entries of its own: one it delivers in the same result as
    // the historical value, and one first delivered while the Space is
    // already degraded by the history.
    let b_entry = Id::new();
    let b_value = "sk-other-value";
    save_runtime_entry(&space, owner, b_entry, "other-key", b_value).await;
    let fresh_entry = Id::new();
    let fresh_value = "sk-fresh-value";
    save_runtime_entry(&space, owner, fresh_entry, "fresh-key", fresh_value).await;
    // Bot A alone may use the first entry; Bot B alone may use its own. The
    // two Bots share the Computer but not their entitlements.
    {
        let mut state = space.plane.state.write().unwrap();
        let mut allow = |entry: Id, bots: VaultBots| {
            state
                .vault
                .iter_mut()
                .find(|view| view.entry == entry)
                .expect("the saved entry")
                .bots = bots;
        };
        allow(a_entry, VaultBots::Chosen(vec![bot_a]));
        // Neither of Bot B's entries is available to any Bot yet.
        allow(b_entry, VaultBots::Chosen(Vec::new()));
        allow(fresh_entry, VaultBots::Chosen(Vec::new()));
    }
    let computer = {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.bots[&bot_a].computer, state.bots[&bot_b].computer,
            "the two Bots share one Computer"
        );
        state.bots[&bot_a].computer
    };

    // Bot A receives its chosen-only value and leaves it in the shared
    // workspace between ordinary text.
    let runtime_a = vault_runtime(&space, (owner, bot_a, chat_a, run_a), workspace.path());
    let result = runtime_a
        .execute(neha_computer::Action::Shell {
            command: "printf 'before %s after' \"$SITE_API_KEY\" > note.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    {
        let uses = space
            .plane
            .store
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .unwrap();
        assert_eq!(uses, vec![a_entry]);
    }

    // Bot B never selects the entry, but its action can read the shared
    // file: the historical value is redacted out of the result and the
    // surrounding text stays. The value is a scrubber input only, so no
    // use is recorded and no value enters the result.
    let runtime_b = vault_runtime(&space, (owner, bot_b, chat_b, run_b), workspace.path());
    assert!(
        runtime_b
            .vault_selection()
            .await
            .expect("the selection")
            .unreadable
            .is_empty(),
        "Bot B never selects the entry"
    );
    let cursor = space.plane.store.last_seq().await.unwrap();
    let result = runtime_b
        .execute(neha_computer::Action::Shell {
            command: "cat note.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        result.output.text.contains("before [redacted] after"),
        "the surrounding text stays and the historical value is redacted: {:?}",
        result.output.text
    );
    assert_no_vault_diagnosis(&result.output.text, "site-api-key", a_value);
    let page = space
        .plane
        .store
        .reader()
        .events_from(cursor, 100)
        .await
        .unwrap();
    let recorded = serde_json::to_string(&page.events).unwrap();
    assert!(
        !recorded.contains(a_value),
        "the historical value appears nowhere in the record"
    );
    {
        let uses = space
            .plane
            .store
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .unwrap();
        assert!(
            !uses.contains(&b_entry) && !uses.contains(&fresh_entry),
            "Bot B has not delivered either of its own entries yet"
        );
    }

    // One result carries both kinds of scrubber input: the value Bot B
    // delivers now and the value Bot A delivered earlier.
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .vault
            .iter_mut()
            .find(|view| view.entry == b_entry)
            .expect("the saved entry")
            .bots = VaultBots::Chosen(vec![bot_b]);
    }
    let result = runtime_b
        .execute(neha_computer::Action::Shell {
            command: "printf '%s|%s' \"$OTHER_KEY\" \"$(cat note.txt)\"".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        result
            .output
            .text
            .contains("[redacted]|before [redacted] after"),
        "both the delivered and the historical value are scrubbed: {:?}",
        result.output.text
    );
    assert_no_vault_diagnosis(&result.output.text, "site-api-key", a_value);
    assert_no_vault_diagnosis(&result.output.text, "other-key", b_value);

    // The entry goes bad after Bot A received it. Bot B can still read the
    // shared file, so the Computer-wide guard withholds its output even
    // though Bot B never selected the entry.
    corrupt_vault_value(&space, a_entry).await;
    let cursor = space.plane.store.last_seq().await.unwrap();
    let result = runtime_b
        .execute(neha_computer::Action::Shell {
            command: "cat note.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_SUCCESS,
        "the withheld note is fixed and neutral"
    );
    assert_eq!(result.error, None);
    assert_no_vault_diagnosis(&result.output.text, "site-api-key", a_value);
    let page = space
        .plane
        .store
        .reader()
        .events_from(cursor, 100)
        .await
        .unwrap();
    let recorded = serde_json::to_string(&page.events).unwrap();
    assert!(
        !recorded.contains(a_value),
        "the secret appears nowhere in the record"
    );
    assert!(
        !recorded.contains("site-api-key"),
        "no entry name reaches the record: {recorded}"
    );

    // A degraded action that also delivers a fresh entry stays withheld:
    // the unknown historical value cannot be scrubbed even though the
    // action's own selection is healthy.
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .vault
            .iter_mut()
            .find(|view| view.entry == fresh_entry)
            .expect("the saved entry")
            .bots = VaultBots::Chosen(vec![bot_b]);
    }
    assert!(
        !space
            .plane
            .store
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .unwrap()
            .contains(&fresh_entry),
        "the fresh entry was never delivered to this Computer"
    );
    let cursor = space.plane.store.last_seq().await.unwrap();
    let result = runtime_b
        .execute(neha_computer::Action::Shell {
            command: "printf '%s|%s' \"$FRESH_KEY\" \"$(cat note.txt)\"".to_owned(),
        })
        .await;
    assert_eq!(
        result.output.text,
        neha_bot::run::redaction::VAULT_WITHHELD_SUCCESS,
        "the unknown historical value still withholds the result"
    );
    assert_no_vault_diagnosis(&result.output.text, "fresh-key", fresh_value);
    {
        let uses = space
            .plane
            .store
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .unwrap();
        assert!(
            uses.contains(&fresh_entry),
            "the fresh delivery is still audited"
        );
    }
    let page = space
        .plane
        .store
        .reader()
        .events_from(cursor, 100)
        .await
        .unwrap();
    let recorded = serde_json::to_string(&page.events).unwrap();
    assert!(
        !recorded.contains(a_value) && !recorded.contains(fresh_value),
        "no value enters the record: {recorded}"
    );
}

#[tokio::test]
async fn mcp_call_fails_before_the_server_when_a_vault_entry_cannot_be_read() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    let value = "sk-live-value";
    save_runtime_entry(&space, owner, entry, "site-api-key", value).await;
    // The selected entry's sealed value goes bad before the call starts.
    corrupt_vault_value(&space, entry).await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    let cursor = space.plane.store.last_seq().await.unwrap();

    // A partially selected scrubber would leave the other values exposed,
    // so the call fails value-free before it contacts the server.
    let answer = runtime
        .mcp_call(Id::new(), "mcp__docs__search", &json!({"query": "hi"}))
        .await;
    assert_eq!(answer.status, neha_computer::ActionStatus::Failed);
    assert!(
        answer
            .error
            .as_deref()
            .is_some_and(|error| !error.is_empty() && !error.contains(value)),
        "the unreadable selection fails the call value-free: {:?}",
        answer.error
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "nothing is recorded for a call that never ran"
    );
}

#[tokio::test]
async fn a_recovered_action_records_a_value_free_failure_when_the_vault_cannot_be_read() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    let value = "sk-live-value";
    save_runtime_entry(&space, owner, entry, "site-api-key", value).await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    // The readable selection is what the recovered output is scrubbed with.
    assert_eq!(
        runtime.recovered_action_values().await.map(|values| values
            .into_iter()
            .map(|value| value.as_str().to_owned())
            .collect::<Vec<_>>()),
        Ok(vec![value.to_owned()])
    );

    let action = neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "write_file".to_owned(),
        arguments: json!({"path": "note.txt", "content": value}),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: false,
        status: neha::record::ActionStatus::Unknown,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    space
        .record(
            Id::new(),
            "recovered-action-start",
            vec![
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": action.id,
                        "tool": "write_file",
                        "arguments": action.arguments.clone(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let mut request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    request.run = run;

    // The value goes bad: the recovered output cannot be scrubbed, so the
    // action records a failure without it instead of the plain text.
    corrupt_vault_value(&space, entry).await;
    let refusal = runtime
        .recovered_action_values()
        .await
        .expect_err("an unreadable entry cannot be scrubbed");
    assert!(refusal.contains("site-api-key"));
    assert!(!refusal.contains(value));
    super::super::record_recovered_action(
        space.plane.store.as_ref(),
        &space.plane.state,
        &request,
        &action,
        String::new(),
        Some(refusal),
        neha::record::ActionStatus::Failed,
        runtime.scrubbed(&[]),
    )
    .await
    .unwrap();

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let finished = page
        .events
        .iter()
        .rev()
        .find(|event| event.kind == EventKind::ActionFinished)
        .expect("the recovered action is recorded");
    assert_eq!(finished.data["status"], json!("failed"));
    assert_eq!(finished.data["output"], json!(""));
    assert!(
        finished.data["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "the value-free failure records an error"
    );
    assert!(
        !serde_json::to_string(&finished.data)
            .unwrap()
            .contains(value),
        "the value-free failure records no output"
    );
}

/// A Computer runtime whose file read fails with the text a Computer's
/// answer carried.
struct FailingReadRuntime {
    error: String,
}

impl neha_computer::ComputerRuntime for FailingReadRuntime {
    #[allow(clippy::manual_async_fn)]
    fn execute(
        &self,
        _action: neha_computer::Action,
    ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
        async { neha_computer::ActionResult::failed("unused") }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        _path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, neha_computer::ByteError>> + Send {
        let error = self.error.clone();
        async move { Err(neha_computer::ByteError::Failed(error)) }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        _path: &str,
        _bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), neha_computer::ByteError>> + Send {
        async { Ok(()) }
    }
}

#[tokio::test]
async fn a_recovered_read_error_never_enters_the_recorded_failure() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    let value = "sk-live-value";
    save_runtime_entry(&space, owner, entry, "site-api-key", value).await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    // The entry is unreadable, and the Computer's own read error echoes the
    // value: that answer text is remote and untrusted.
    corrupt_vault_value(&space, entry).await;
    let action = neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "write_file".to_owned(),
        arguments: json!({"path": "note.txt", "content": "asked"}),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: false,
        status: neha::record::ActionStatus::Unknown,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    let start_command = Id::new();
    space
        .record(
            start_command,
            "recovered-read-error-start",
            vec![
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": action.id,
                        "tool": "write_file",
                        "arguments": action.arguments.clone(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let mut request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    request.run = run;
    // The Space confirms the command that started the run; this fixture's
    // recorded command stands in for it.
    request.command = start_command;

    // The Computer's ByteError is replaced by a fixed value-free sentence.
    let failing = FailingReadRuntime {
        error: format!("cannot read /home/scout/note.txt: the bytes {value} could not be copied"),
    };
    let detail = super::super::verify_recovered_action(&failing, &action)
        .await
        .expect_err("a read failure cannot be verified");
    assert!(!detail.is_empty(), "the read failure is a fixed refusal");
    assert!(
        !detail.contains(value),
        "the Computer's text is never interpolated"
    );

    // The unreadable selection records a value-free failure for the action.
    let refusal = runtime
        .recovered_action_values()
        .await
        .expect_err("an unreadable entry cannot be scrubbed");
    assert!(
        !refusal.contains(value),
        "the refusal is value-free: {refusal}"
    );
    super::super::record_recovered_action(
        space.plane.store.as_ref(),
        &space.plane.state,
        &request,
        &action,
        String::new(),
        Some(refusal),
        neha::record::ActionStatus::Failed,
        runtime.scrubbed(&[]),
    )
    .await
    .unwrap();

    // The run ends with the fixed sentence, and the reply is value-free.
    let reply = super::super::unrecoverable_action_reply(&detail);
    assert!(!reply.contains(value));
    super::super::finish_completion(
        space.plane.store.as_ref(),
        &space.plane.state,
        &request,
        super::super::RunOutcome::Reply {
            text: reply.clone(),
            usage: neha::usage::Usage::default(),
            succeeded: false,
            error_code: None,
            error: None,
        },
        &space.plane.runs,
        space.plane.as_ref(),
        None,
        None,
    )
    .await
    .unwrap();

    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    let recorded = serde_json::to_string(&page.events).unwrap();
    assert!(
        !recorded.contains(value),
        "the value appears nowhere in the record"
    );
    assert!(
        page.events
            .iter()
            .any(|event| event.kind == EventKind::ActionFinished
                && event.data["error"]
                    .as_str()
                    .is_some_and(|error| !error.is_empty())),
        "the value-free failure is recorded"
    );
    assert!(
        !format!("{:?}", *space.plane.state.read().unwrap()).contains(value),
        "the value appears nowhere in the projection"
    );
    let finished_command = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished)
        .expect("RunFinished recorded")
        .command
        .expect("RunFinished command recorded");
    let completion_record = space
        .plane
        .store
        .command(finished_command)
        .await
        .unwrap()
        .expect("completion command recorded");
    assert!(
        completion_record.result.is_none(),
        "finish_completion does not persist reply text into commands.result"
    );
}

#[tokio::test]
async fn only_a_usable_vault_secret_reaches_the_actions_environment() {
    let (space, owner, bot, _chat, _run) = vault_recorder_space().await;
    let delivered = Id::new();
    let hidden = Id::new();
    let missing = Id::new();
    save_runtime_entry(&space, owner, delivered, "site-api-key", "sk-live-value").await;
    save_runtime_entry(&space, owner, hidden, "private-key", "sk-hidden-value").await;
    save_legacy_runtime_entry(&space, owner, missing, "gone").await;
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .vault
            .iter_mut()
            .find(|view| view.entry == hidden)
            .expect("the hidden entry")
            .bots = VaultBots::Chosen(vec![Id::new()]);
    }

    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner,
        bot,
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        environment.len(),
        1,
        "only the Bot's own readable entry is delivered"
    );
    assert_eq!(environment[0].entry, delivered);
    assert_eq!(environment[0].variables[0].0, "SITE_API_KEY");
    assert_eq!(environment[0].values[0], "sk-live-value");
    assert_eq!(
        unreadable.len(),
        1,
        "an entry the Bot cannot use is unavailable, not unreadable"
    );
    assert_eq!(unreadable[0].entry, missing);
    assert_eq!(unreadable[0].name, "gone");
}

#[tokio::test]
async fn a_corrupt_stored_value_is_unreadable_not_fatal() {
    let (space, owner, bot, _chat, _run) = vault_recorder_space().await;
    let healthy = Id::new();
    let corrupt = Id::new();
    save_runtime_entry(&space, owner, healthy, "site-api-key", "sk-live-value").await;
    save_runtime_entry(&space, owner, corrupt, "damaged-key", "sk-damaged-value").await;
    corrupt_vault_value(&space, corrupt).await;

    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner,
        bot,
        None,
    )
    .await
    .unwrap();

    assert_eq!(environment.len(), 1);
    assert_eq!(environment[0].values[0], "sk-live-value");
    assert_eq!(unreadable.len(), 1);
    assert_eq!(unreadable[0].entry, corrupt);
    assert_eq!(unreadable[0].name, "damaged-key");
}

#[tokio::test]
async fn a_legacy_entry_with_a_missing_file_is_unreadable_for_strict_callers() {
    use neha_computer::ComputerRuntime;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let workspace = tempfile::tempdir().unwrap();
    let entry = Id::new();
    // A record written before generations existed has no imported value:
    // the Space cannot read the value the User expects.
    save_legacy_runtime_entry(&space, owner, entry, "site-api-key").await;
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());

    // An ordinary action runs; the entry's variable is simply absent.
    let result = runtime
        .execute(neha_computer::Action::Shell {
            command: "printf '%s' \"${SITE_API_KEY:-unset}\"".to_owned(),
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        result.output.text.contains("unset"),
        "the entry is left out of the delivery: {:?}",
        result.output.text
    );

    // A recovered output cannot be scrubbed for a value the Space cannot
    // read, so the recovered path refuses value-free.
    let refusal = runtime
        .recovered_action_values()
        .await
        .expect_err("a legacy-missing entry cannot be scrubbed");
    assert!(refusal.contains("site-api-key"));
    assert!(
        !refusal.contains("sk-"),
        "the refusal names no value: {refusal}"
    );

    // An MCP call fails value-free before the server is contacted.
    let answer = runtime
        .mcp_call(Id::new(), "mcp__docs__search", &json!({"query": "hi"}))
        .await;
    assert_eq!(answer.status, neha_computer::ActionStatus::Failed);
    assert!(
        answer
            .error
            .as_deref()
            .is_some_and(|error| !error.is_empty()),
        "the unreadable selection fails the call value-free"
    );

    // The listing shows the entry as needing attention, with no reason.
    let listed = list(&space, owner, None).await;
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["entry"], json!(entry));
    assert_eq!(entries[0]["readable"], json!(false));
    assert!(entries[0].get("reason").is_none());
}

/// Adds a second Bot to the fixture's Computer, with its own Chat and a
/// started run, the way `vault_recorder_space` records the first.
async fn add_bot_to_fixture_computer(space: &TestSpace, owner: Id) -> (Id, Id, Id) {
    let computer = {
        let state = space.plane.state.read().unwrap();
        state
            .bots
            .values()
            .next()
            .expect("the fixture Bot")
            .computer
    };
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let command = Id::new();
    let message = Id::new();
    space
        .record(
            Id::new(),
            "vault-recorder-second-bot",
            vec![
                // The fixture's Hosted Computer was created exclusive; the
                // shared-Computer case needs it open to a second Bot.
                EventDraft::new(
                    EventKind::ComputerUpdated,
                    Author::User(owner),
                    json!({"computer": computer, "sharing": "shared"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout Two",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    (bot, chat, run)
}

/// Builds the recorder one Vault call of the fixture run writes through.

#[tokio::test]
async fn a_credential_request_waits_and_answers_after_the_user_saves() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let arguments = json!({
        "label": "Deploy key",
        "purpose": "Push the release",
        "kind": "secret",
        "name": "site-api-key",
    });
    let call = LoopCall {
        call: "call-1".to_owned(),
        tool: "request_credential".to_owned(),
        arguments: arguments.clone(),
        ..LoopCall::default()
    };
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), vec![call.clone()]);

    // The first call records the request and leaves the run waiting.
    assert_eq!(recorder.vault(1, &call).await.unwrap(), VaultAnswer::Wait);
    let request_id = {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.runs[&run].status,
            neha_record::state::RunStatus::Waiting
        );
        state.runs[&run]
            .vault_request
            .expect("the waiting Run records its VaultRequest id")
    };
    let request = space
        .plane
        .store
        .reader()
        .vault_request(request_id)
        .await
        .unwrap()
        .expect("VaultRequest stored in SQL");
    assert_eq!(request.step, 1);
    assert_eq!(request.index, 0);
    assert_eq!(request.call, "call-1");
    assert_eq!(request.name, "site-api-key");
    assert_eq!(request.label, "Deploy key");
    assert_eq!(request.purpose, "Push the release");
    assert_eq!(request.replace, None);

    // The User saves the entry; the next call answers with the saved name.
    space
        .record(
            Id::new(),
            "vault-save",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": request.request,
                        "owner": owner,
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Deploy key",
                        "hint": "Push the release",
                        "bots": "all",
                        "request": request.request,
                        "replaced": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        recorder.vault(1, &call).await.unwrap(),
        VaultAnswer::Answered(
            "Saved the Vault entry \"site-api-key\". Its value never enters this conversation."
                .to_owned()
        )
    );
    {
        let stored = space
            .plane
            .store
            .reader()
            .vault_request(request.request)
            .await
            .unwrap()
            .unwrap();
        assert!(stored.saved && stored.answered);
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.vault_answer(run, 1, "call-1"),
            Some(
                "Saved the Vault entry \"site-api-key\". Its value never enters this conversation."
            )
        );
    }
    // A replay reads the recorded answer and asks nothing again.
    assert_eq!(
        recorder.vault(1, &call).await.unwrap(),
        VaultAnswer::Answered(
            "Saved the Vault entry \"site-api-key\". Its value never enters this conversation."
                .to_owned()
        )
    );
}

#[tokio::test]
async fn a_vault_listing_and_retired_delete_see_only_the_bots_entries() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let other = Id::new();
    let usable = Id::new();
    let hidden = Id::new();
    space
        .record(
            Id::new(),
            "vault-entries",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": usable,
                        "owner": owner,
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Deploy key",
                        "hint": "Push the release",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": hidden,
                        "owner": owner,
                        "kind": "secret",
                        "name": "private-key",
                        "label": "Other key",
                        "hint": "Not for this Bot",
                        "bots": {"chosen": [other]},
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());

    let list = LoopCall {
        call: "call-1".to_owned(),
        tool: "list_credentials".to_owned(),
        arguments: json!({}),
        ..LoopCall::default()
    };
    let answer = recorder.vault(1, &list).await.unwrap();
    let VaultAnswer::Answered(answer) = answer else {
        panic!("a listing never waits");
    };
    assert_eq!(
        answer,
        "The Vault holds these entries you may use:\n\
         - site-api-key (secret): Deploy key — Push the release\n  env: SITE_API_KEY",
        "only the entry this Bot may use is listed"
    );

    // The retired delete tool refuses uniformly, whether or not the Bot may
    // use the named entry, so an in-flight call can neither probe the Vault
    // nor remove an entry.
    let refusal =
        "Bots cannot delete Vault credentials; ask the user to remove it in Vault settings.";
    let hidden_delete = LoopCall {
        call: "call-2".to_owned(),
        tool: "delete_credential".to_owned(),
        arguments: json!({"name": "private-key"}),
        ..LoopCall::default()
    };
    assert_eq!(
        recorder.vault(1, &hidden_delete).await.unwrap(),
        VaultAnswer::Answered(refusal.to_owned())
    );
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .vault_entry(hidden)
            .is_some()
    );

    // A usable entry is not removed either; the refusal is recorded as the
    // tool's result and the entry stays in the Vault.
    let usable_delete = LoopCall {
        call: "call-3".to_owned(),
        tool: "delete_credential".to_owned(),
        arguments: json!({"name": "site-api-key"}),
        ..LoopCall::default()
    };
    assert_eq!(
        recorder.vault(1, &usable_delete).await.unwrap(),
        VaultAnswer::Answered(refusal.to_owned())
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.vault_entry(usable).is_some());
        assert_eq!(state.vault_answer(run, 1, "call-3"), Some(refusal));
    }
}

/// Saves one Vault entry for the fixture's owner, as the record does.
///
/// Returns the sealed generation the record names.
async fn save_runtime_entry(
    space: &TestSpace,
    owner: Id,
    entry: Id,
    name: &str,
    value: &str,
) -> Id {
    let sealed = Id::new();
    let ciphertext = space
        .plane
        .secrets
        .seal_vault_value(entry, owner, sealed, value)
        .unwrap();
    space
        .record_with_vault(
            Id::new(),
            "vault-runtime-saved",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": entry,
                        "owner": owner,
                        "kind": "secret",
                        "name": name,
                        "label": "Site API key",
                        "hint": "Use it to call the site.",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                        "sealed": sealed,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner,
                sealed,
                ciphertext,
            }],
        )
        .await;

    sealed
}

#[tokio::test]
async fn reasoning_redaction_erases_current_and_historical_values_before_reads() {
    use neha::surface::{CommandCall, RunItemDetail, RunItemTarget, RunTrace, ThinkingLevel};
    use neha_loop::model::ReasoningCapture;

    let (space, owner, bot, chat, run, _command) = vault_space().await;
    space
        .record(
            Id::new(),
            "start-reasoning-run",
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "message": Id::new(),
                        "command": Id::new(),
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let current = Id::new();
    save_runtime_entry(
        &space,
        owner.id,
        current,
        "current-key",
        "sk-current-secret",
    )
    .await;
    let historical = Id::new();
    save_runtime_entry(
        &space,
        owner.id,
        historical,
        "old-key",
        "sk-historical-secret",
    )
    .await;
    record_vault_use(&space, owner.id, bot, historical).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .vault
        .iter_mut()
        .find(|view| view.entry == historical)
        .unwrap()
        .bots = VaultBots::Chosen(vec![Id::new()]);
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner.id,
        run,
    );
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner.id, bot, chat, run), Vec::new());
    recorder.model_name = "reasoning-model".to_owned();
    recorder.thinking_level = Some(ThinkingLevel::High);
    recorder.reasoning_redactor = Some(&redactor);
    let usage = neha::usage::Usage {
        reasoning: 3,
        ..neha::usage::Usage::default()
    };
    recorder
        .reply(
            1,
            Some("answer".to_owned()),
            Some(ReasoningCapture {
                text: Some("thinking sk-current-secret\0 then sk-historical-secret".to_owned()),
                redacted: false,
            }),
            Vec::new(),
            usage,
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
        .unwrap();
    recorder
        .step(1, usage, 0, Vec::new(), Vec::new())
        .await
        .unwrap();

    let stored = space.plane.store.reasoning(run, 1).await.unwrap().unwrap();
    let text = stored.row.text.unwrap();
    assert_eq!(text.matches("[redacted]").count(), 2, "{text}");
    assert!(!text.contains("sk-current-secret"));
    assert!(!text.contains("sk-historical-secret"));
    assert!(!text.contains('\0'), "PostgreSQL TEXT cannot carry NUL");
    assert!(!stored.row.preview.contains("sk-current-secret"));
    assert!(!stored.row.preview.contains("sk-historical-secret"));
    assert!(!stored.row.preview.contains('\0'));
    assert!(!stored.row.redacted);

    let session = crate::identity::Session {
        id: Id::new(),
        kind: "cli".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let trace = super::super::execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::RunTrace(RunTrace {
            run,
            step_cursor: None,
            action_cursor: None,
            direction: None,
            limit: None,
            include_internal: false,
        }),
    )
    .await
    .unwrap()
    .result;
    assert_eq!(trace["run"]["model"], json!("reasoning-model"));
    assert_eq!(trace["run"]["thinking"], json!("high"));
    let shown = trace["steps"][0]["reasoning"]["text"].as_str().unwrap();
    assert_eq!(shown.matches("[redacted]").count(), 2, "{shown}");
    assert!(!shown.contains("sk-current-secret"));
    assert!(!shown.contains("sk-historical-secret"));
    assert!(!shown.contains('\0'));
    let detail = super::super::execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::RunItemDetail(RunItemDetail {
            run,
            target: RunItemTarget::Step { step: 1 },
        }),
    )
    .await
    .unwrap()
    .result;
    let shown = detail["reasoning"]["text"].as_str().unwrap();
    assert_eq!(shown.matches("[redacted]").count(), 2, "{shown}");
    assert!(!shown.contains("sk-current-secret"));
    assert!(!shown.contains("sk-historical-secret"));
    assert!(!shown.contains('\0'));
}

#[tokio::test]
async fn reasoning_that_reassembles_a_vault_value_is_hidden_before_reads() {
    use neha::surface::{CommandCall, RunItemDetail, RunItemTarget, RunTrace};
    use neha_loop::model::ReasoningCapture;

    let (space, owner, bot, chat, run, _command) = vault_space().await;
    space
        .record(
            Id::new(),
            "start-reasoning-run",
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "message": Id::new(),
                        "command": Id::new(),
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    save_runtime_entry(&space, owner.id, Id::new(), "folded", "folded secret").await;
    save_runtime_entry(&space, owner.id, Id::new(), "seam", "seam-secret").await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner.id,
        run,
    );
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner.id, bot, chat, run), Vec::new());
    recorder.reasoning_redactor = Some(&redactor);
    let seam = format!(
        "{}{}{}{}{}",
        "h".repeat(16 * 1024 - 5),
        &"seam-secret"[..5],
        "m".repeat(100),
        &"seam-secret"[5..],
        "t".repeat(48 * 1024 - "secret".len()),
    );
    for (step, text) in [(1, "folded\tsecret".to_owned()), (2, seam)] {
        let usage = neha::usage::Usage {
            reasoning: 1,
            ..neha::usage::Usage::default()
        };
        recorder
            .reply(
                step,
                Some("answer".to_owned()),
                Some(ReasoningCapture {
                    text: Some(text),
                    redacted: true,
                }),
                Vec::new(),
                usage,
                Vec::new(),
                Vec::new(),
                None,
                Vec::new(),
            )
            .await
            .unwrap();
        recorder
            .step(step, usage, 0, Vec::new(), Vec::new())
            .await
            .unwrap();
        let stored = space
            .plane
            .store
            .reasoning(run, step)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.row.text, None);
        assert!(stored.row.preview.is_empty());
        assert_eq!(stored.row.text_bytes, 0);
        assert_eq!(stored.row.omitted_bytes, 0);
        assert!(stored.row.redacted, "the Provider's flag is unchanged");
    }
    assert_eq!(space.plane.state.read().unwrap().run_replies(run).len(), 2);

    let session = crate::identity::Session {
        id: Id::new(),
        kind: "cli".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let trace = super::super::execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::RunTrace(RunTrace {
            run,
            step_cursor: None,
            action_cursor: None,
            direction: None,
            limit: None,
            include_internal: false,
        }),
    )
    .await
    .unwrap()
    .result;
    assert_eq!(trace["steps"].as_array().unwrap().len(), 2);
    for step in trace["steps"].as_array().unwrap() {
        let reasoning = &step["reasoning"];
        assert_eq!(reasoning["provided"], json!(false));
        assert_eq!(reasoning["redacted"], json!(true));
        assert!(reasoning.get("preview").is_none());
        assert!(reasoning.get("text").is_none());
    }
    let detail = super::super::execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::RunItemDetail(RunItemDetail {
            run,
            target: RunItemTarget::Step { step: 1 },
        }),
    )
    .await
    .unwrap()
    .result;
    assert_eq!(detail["reasoning"]["provided"], json!(false));
    assert_eq!(detail["reasoning"]["redacted"], json!(true));
    assert!(detail["reasoning"]["text"].is_null());
}

#[tokio::test]
async fn unreadable_historical_reasoning_is_hidden_without_losing_the_reply() {
    use neha_loop::model::ReasoningCapture;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let entry = Id::new();
    save_runtime_entry(&space, owner, entry, "old-key", "sk-old-secret").await;
    record_vault_use(&space, owner, bot, entry).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .vault
        .iter_mut()
        .find(|view| view.entry == entry)
        .unwrap()
        .bots = VaultBots::Chosen(vec![Id::new()]);
    let mut connection =
        sqlx::SqliteConnection::connect(space.home.db_path().to_string_lossy().as_ref())
            .await
            .unwrap();
    sqlx::query("DROP TABLE vault_values")
        .execute(&mut connection)
        .await
        .unwrap();
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    );
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.reasoning_redactor = Some(&redactor);
    recorder
        .reply(
            1,
            Some("answer".to_owned()),
            Some(ReasoningCapture {
                text: Some("thinking sk-old-secret".to_owned()),
                redacted: false,
            }),
            Vec::new(),
            neha::usage::Usage::default(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
        .unwrap();

    assert_eq!(space.plane.state.read().unwrap().run_replies(run).len(), 1);
    let stored = space.plane.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.row.text, None);
    assert!(
        !stored.row.redacted,
        "a local Vault read failure does not change the Provider's flag"
    );
}

#[tokio::test]
async fn reasoning_truncates_after_redaction_and_a_retry_removes_stale_text() {
    use neha::surface::ThinkingLevel;
    use neha_loop::model::ReasoningCapture;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    );
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.model_name = "model-a".to_owned();
    recorder.thinking_level = Some(ThinkingLevel::High);
    recorder.reasoning_redactor = Some(&redactor);
    recorder
        .reply(
            1,
            Some("answer".to_owned()),
            Some(ReasoningCapture {
                text: Some("é界".repeat(16_000)),
                redacted: false,
            }),
            Vec::new(),
            neha::usage::Usage::default(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
        .unwrap();
    let stored = space.plane.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.row.text.as_ref().unwrap().len(), 65_532);
    assert_eq!(stored.row.text_bytes, 65_532);
    assert_eq!(stored.row.omitted_bytes, 14_468);

    recorder.model_name = "model-b".to_owned();
    recorder.thinking_level = Some(ThinkingLevel::Low);
    recorder
        .reply(
            1,
            Some("retry".to_owned()),
            None,
            Vec::new(),
            neha::usage::Usage::default(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(space.plane.store.reasoning(run, 1).await.unwrap().is_none());
    let metadata = space.plane.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "model-b");
    assert_eq!(metadata[&run].thinking_level, Some(ThinkingLevel::Low));
    assert!(!metadata[&run].has_reasoning);
}

/// The custom schema three structured tests share: one required public field,
/// one required secret, and one optional secret field.
fn custom_schema() -> neha::vault::VaultSchema {
    neha::vault::VaultSchema::new(
        vec![
            neha::vault::VaultFieldSpec::text("endpoint", "Endpoint"),
            neha::vault::VaultFieldSpec::secret_text("api_key", "API key"),
            neha::vault::VaultFieldSpec::secret_text("passphrase", "Passphrase"),
        ],
        vec!["endpoint".to_owned(), "api_key".to_owned()],
    )
}

fn custom_secret_set(name: &str, endpoint: &str, api_key: &str) -> VaultSet {
    VaultSet {
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: "Custom key".to_owned(),
        hint: "Call the service.".to_owned(),
        value: None,
        template: Some(neha::vault::VaultTemplate::Custom),
        schema: Some(Box::new(custom_schema())),
        values: Some(BTreeMap::from([("endpoint".to_owned(), json!(endpoint))])),
        secrets: Some(BTreeMap::from([(
            "api_key".to_owned(),
            api_key.to_owned().into(),
        )])),
        bots: None,
    }
}

fn contact_set(name: &str, contact: &str) -> VaultSet {
    VaultSet {
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: "Ada's contact".to_owned(),
        hint: "Reach Ada.".to_owned(),
        value: None,
        template: Some(neha::vault::VaultTemplate::Contact),
        schema: None,
        values: Some(BTreeMap::from([
            ("contact".to_owned(), json!(contact)),
            ("phone".to_owned(), json!("+15550100")),
            ("email".to_owned(), json!("ada@example.test")),
            ("address".to_owned(), json!("1 Analytical Engine Way")),
        ])),
        secrets: None,
        bots: None,
    }
}

#[tokio::test]
async fn a_structured_entry_saves_lists_and_replaces_its_fields() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            custom_secret_set("acme-erp", "https://erp.example.test", "sk-acme-erp"),
        )
        .await
        .unwrap(),
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the structured entry");
        assert_eq!(view.template, Some(neha::vault::VaultTemplate::Custom));
        assert!(view.schema.is_some());
        assert_eq!(
            view.values
                .as_ref()
                .and_then(|values| values.get("endpoint")),
            Some(&json!("https://erp.example.test"))
        );
        let variables = view.variables();
        assert_eq!(variables[0].variable, "ACME_ERP_API_KEY");
    }
    // The stored plaintext is a JSON object of the secret fields.
    let sealed = vault_sealed(&space, entry).expect("the sealed generation");
    let rows = space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .unwrap();
    let ciphertext = rows.get(&entry).expect("the stored row");
    let plaintext = space
        .plane
        .secrets
        .open_vault_value(entry, owner.id, sealed, &ciphertext.ciphertext)
        .unwrap();
    let decoded = neha::vault::decode_secret_values_clearing(Some(&custom_schema()), &plaintext)
        .expect("JSON");
    assert_eq!(decoded["api_key"].as_str(), "sk-acme-erp");

    // A patch names only the optional field; the required one stays sealed.
    super::super::vault_replace(
        &context,
        &owner,
        Id::new(),
        "replace".to_owned(),
        entry,
        None,
        Some(BTreeMap::from([(
            "passphrase".to_owned(),
            "hunter2-pass".to_owned().into(),
        )])),
    )
    .await
    .unwrap();
    let sealed = vault_sealed(&space, entry).expect("the replacement generation");
    let rows = space
        .plane
        .store
        .backend()
        .vault_values_for(&[entry])
        .await
        .unwrap();
    let plaintext = space
        .plane
        .secrets
        .open_vault_value(entry, owner.id, sealed, &rows[&entry].ciphertext)
        .unwrap();
    let decoded = neha::vault::decode_secret_values_clearing(Some(&custom_schema()), &plaintext)
        .expect("JSON");
    assert_eq!(
        decoded
            .get("passphrase")
            .map(neha::vault::SecretString::as_str),
        Some("hunter2-pass")
    );
    assert_eq!(
        decoded
            .get("api_key")
            .map(neha::vault::SecretString::as_str),
        Some("sk-acme-erp"),
        "an absent patch field keeps the stored secret"
    );

    // Clearing a required secret is refused before anything is sealed.
    let error = refused(
        super::super::vault_replace(
            &context,
            &owner,
            Id::new(),
            "clear-required".to_owned(),
            entry,
            None,
            Some(BTreeMap::from([(
                "api_key".to_owned(),
                "".to_owned().into(),
            )])),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    // The public values change through `vault_update`, and the event is v2.
    let updated = super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "update".to_owned(),
        VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: None,
            values: Some(BTreeMap::from([(
                "endpoint".to_owned(),
                json!("https://erp2.example.test"),
            )])),
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.events[0].version, 2);
    let listed = list(&space, owner.id, None).await;
    assert_eq!(
        listed["entries"][0]["values"]["endpoint"],
        json!("https://erp2.example.test")
    );
    assert_eq!(listed["entries"][0]["template"], json!("custom"));
    let fields = listed["entries"][0]["schema"]["fields"]
        .as_array()
        .expect("the schema names its fields");
    assert!(
        fields
            .iter()
            .any(|field| field["key"] == json!("api_key") && field["x-secret"] == json!(true)),
        "{}",
        listed["entries"][0]["schema"]
    );
    let variables = listed["entries"][0]["variables"].as_array().unwrap();
    assert_eq!(variables[0]["variable"], json!("ACME_ERP_API_KEY"));
}

#[tokio::test]
async fn a_contact_entry_saves_and_lists_without_a_secret() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-contact".to_owned(),
            contact_set("ada-contact", "Ada Lovelace"),
        )
        .await
        .unwrap(),
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the contact entry");
        assert_eq!(view.template, Some(neha::vault::VaultTemplate::Contact));
        assert_eq!(view.kind, VaultKind::Secret);
        assert!(view.schema.is_none(), "the template owns the schema");
        assert_eq!(
            view.values
                .as_ref()
                .and_then(|values| values.get("contact")),
            Some(&json!("Ada Lovelace"))
        );
        assert!(
            view.variables().is_empty(),
            "a contact entry delivers no variable"
        );
    }
    // Every field is public, so the sealed payload holds no secret.
    assert_eq!(vault_value(&space, entry).await.as_deref(), Some("{}"));

    let listed = list(&space, owner.id, None).await;
    assert_eq!(listed["entries"][0]["template"], json!("contact"));
    assert_eq!(
        listed["entries"][0]["values"]["contact"],
        json!("Ada Lovelace")
    );
    assert_eq!(
        listed["entries"][0]["variables"],
        json!([]),
        "a contact entry delivers no variable"
    );
    assert_eq!(listed["entries"][0]["readable"], json!(true));
    let fields = listed["entries"][0]["schema"]["fields"]
        .as_array()
        .expect("the contact schema names its fields");
    let keys: Vec<&str> = fields
        .iter()
        .map(|field| field["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["contact", "phone", "email", "address"]);
    assert!(
        fields.iter().all(|field| field.get("x-secret").is_none()),
        "no contact field is secret: {}",
        listed["entries"][0]["schema"]
    );

    // A sealed row can stop opening after a restore. A public-only entry has
    // nothing to open, so it stays readable and needs no repair.
    corrupt_vault_value(&space, entry).await;
    let after = list(&space, owner.id, None).await;
    assert_eq!(
        after["entries"][0]["readable"],
        json!(true),
        "a contact entry does not depend on its sealed row"
    );
}

#[tokio::test]
async fn a_legacy_value_that_starts_with_a_brace_is_not_read_as_structured() {
    let (space, owner, bot, _chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let raw = "{\"token\":\"sk-json-looking\"}";
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set(raw),
        )
        .await
        .unwrap(),
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the entry");
        assert!(view.schema.is_none(), "a legacy entry names no schema");
        assert!(view.values.is_none());
    }
    assert_eq!(vault_value(&space, entry).await.as_deref(), Some(raw));
    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        Some(run),
    )
    .await
    .unwrap();
    assert!(unreadable.is_empty());
    assert_eq!(environment.len(), 1);
    assert_eq!(environment[0].variables[0].0, "SITE_API_KEY");
    assert_eq!(environment[0].values[0], raw);
}

#[tokio::test]
async fn a_persistent_grant_adds_the_bot_to_the_entry() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let existing = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            VaultSet {
                bots: Some(VaultBots::Chosen(Vec::new())),
                ..secret_set("sk-grant-value")
            },
        )
        .await
        .unwrap(),
    );
    let request = vault_request(&space, owner.clone(), bot, chat, run, "deploy-key", None).await;
    let granted = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "grant".to_owned(),
        request,
        None,
        None,
        None,
        Some(neha::surface::VaultGrant {
            entry: existing,
            persistent: true,
        }),
        false,
    )
    .await
    .unwrap();
    assert_eq!(granted.result["granted"], json!(true));
    assert_eq!(granted.result["entry"], json!(existing));
    assert_eq!(
        granted
            .events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>(),
        vec![EventKind::VaultRequestGranted]
    );
    {
        let state = space.plane.state.read().unwrap();
        let entry = state.vault_entry(existing).expect("the granted entry");
        assert_eq!(
            entry.bots,
            VaultBots::Chosen(vec![bot]),
            "the Bot joins the entry's chosen list"
        );
        assert!(
            state.vault_run_grants.is_empty(),
            "a lasting grant records no run grant"
        );
        assert_eq!(
            state.runs[&run].status,
            neha_record::state::RunStatus::Running
        );
        assert!(state.usable_vault_entries(owner.id, bot, Some(run))[0].entry == existing);
    }
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .granted_entry,
        Some(existing)
    );
}

#[tokio::test]
async fn a_one_off_grant_admits_the_entry_to_its_run_only() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let existing = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            VaultSet {
                bots: Some(VaultBots::Chosen(Vec::new())),
                ..secret_set("sk-grant-value")
            },
        )
        .await
        .unwrap(),
    );
    let request = vault_request(&space, owner.clone(), bot, chat, run, "deploy-key", None).await;
    super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "grant".to_owned(),
        request,
        None,
        None,
        None,
        Some(neha::surface::VaultGrant {
            entry: existing,
            persistent: false,
        }),
        false,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.vault_run_grants.contains(&(run, existing)));
        assert_eq!(
            state.vault_entry(existing).expect("the entry").bots,
            VaultBots::Chosen(Vec::new()),
            "a one-off grant leaves the entry's sharing alone"
        );
        assert_eq!(
            state.usable_vault_entries(owner.id, bot, Some(run))[0].entry,
            existing
        );
        assert!(
            state.usable_vault_entries(owner.id, bot, None).is_empty(),
            "the grant admits the entry to the run, not the Vault"
        );
    }
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .granted_entry,
        Some(existing)
    );
}

#[tokio::test]
async fn a_one_off_entry_is_dropped_when_its_run_finishes() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    let submitted = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "ephemeral".to_owned(),
        request,
        Some("sk-one-off-value".to_owned().into()),
        None,
        None,
        None,
        true,
    )
    .await
    .unwrap();
    assert_eq!(submitted.result["ephemeral"], json!(true));
    let entry = answered_entry(&submitted);
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the one-off entry");
        assert_eq!(view.ephemeral_run, Some(run));
        assert_eq!(
            state.vault_count(owner.id),
            0,
            "a one-off entry is not counted"
        );
    }
    assert!(
        list(&space, owner.id, None).await["entries"]
            .as_array()
            .unwrap()
            .is_empty(),
        "a one-off entry never joins the listed Vault"
    );
    {
        let (environment, unreadable) = super::super::secret_environment(
            space.plane.store.backend(),
            &space.plane.state,
            space.plane.secrets.as_ref(),
            owner.id,
            bot,
            Some(run),
        )
        .await
        .unwrap();
        assert!(unreadable.is_empty());
        assert_eq!(environment.len(), 1);
        assert_eq!(environment[0].values[0], "sk-one-off-value");
    }
    let deletes = crate::commit::ephemeral_vault_deletes(&space.plane.state, run);
    assert_eq!(deletes.len(), 1, "the Run's end names one value row");
    assert!(
        matches!(&deletes[0], neha_record_sql::store::VaultValueWrite::Delete { entry: deleted } if *deleted == entry),
        "the Run's end deletes its one-off entry's value"
    );

    // The record's end drops the entry from the projection.
    space
        .record(
            Id::new(),
            "finish-run",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded"}),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let state = space.plane.state.read().unwrap();
    assert!(state.vault_entry(entry).is_none());
    assert!(state.vault_run_grants.is_empty());
}

#[tokio::test]
async fn a_card_for_another_shape_never_upgrades_an_entry_in_place() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let legacy = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-legacy-value"),
        )
        .await
        .unwrap(),
    );
    // An SSH card replaces the single-value entry under the same name.
    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        neha::vault::VaultTemplate::Ssh,
        Some(BTreeMap::from([
            ("host".to_owned(), json!("10.0.1.5")),
            ("username".to_owned(), json!("ubuntu")),
        ])),
        Some(legacy),
    )
    .await;
    let error = refused(
        super::super::vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit".to_owned(),
            request,
            None,
            Some(BTreeMap::from([(
                "private_key".to_owned(),
                "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----"
                    .to_owned()
                    .into(),
            )])),
            None,
            None,
            false,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    // Nothing was sealed: the legacy value and generation are untouched.
    assert_eq!(
        vault_value(&space, legacy).await.as_deref(),
        Some("sk-legacy-value")
    );
    let card = space
        .plane
        .store
        .reader()
        .vault_request(request)
        .await
        .unwrap()
        .unwrap();
    assert!(card.pending(), "the card stays unanswered");
    assert!(card.granted_entry.is_none());
}

#[tokio::test]
async fn a_structured_card_saves_defaults_and_delivers_a_file() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
               b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ\n\
               -----END OPENSSH PRIVATE KEY-----";
    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "prod-bastion",
        neha::vault::VaultTemplate::Ssh,
        Some(BTreeMap::from([
            ("host".to_owned(), json!("10.0.1.5")),
            ("username".to_owned(), json!("ubuntu")),
        ])),
        None,
    )
    .await;
    let submitted = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "submit".to_owned(),
        request,
        None,
        Some(BTreeMap::from([
            ("private_key".to_owned(), pem.to_owned().into()),
            ("passphrase".to_owned(), "key-pass".to_owned().into()),
        ])),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    let entry = answered_entry(&submitted);
    assert_eq!(submitted.events[0].version, 2, "a structured save is v2");
    assert_eq!(submitted.events[0].data["template"], json!("ssh"));
    assert!(submitted.events[0].data["schema"].is_null());
    assert_eq!(
        submitted.events[0].data["values"],
        json!({"host": "10.0.1.5", "username": "ubuntu"}),
        "the card's absent public fields take the request's defaults"
    );
    assert!(
        !serde_json::to_string(&submitted.events)
            .unwrap()
            .contains(pem),
        "the record carries no secret"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the structured entry");
        assert_eq!(view.template, Some(neha::vault::VaultTemplate::Ssh));
        assert_eq!(view.values.as_ref().unwrap()["host"], json!("10.0.1.5"));
    }
    let listed = list(&space, owner.id, None).await;
    assert_eq!(listed["entries"][0]["template"], json!("ssh"));
    assert_eq!(listed["entries"][0]["values"]["username"], json!("ubuntu"));
    let variables = listed["entries"][0]["variables"].as_array().unwrap();
    let named: Vec<&str> = variables
        .iter()
        .map(|variable| variable["variable"].as_str().unwrap())
        .collect();
    assert_eq!(
        named,
        vec![
            "PROD_BASTION_PRIVATE_KEY_FILE",
            "PROD_BASTION_PASSPHRASE",
            "PROD_BASTION_PASSWORD"
        ]
    );

    // Delivery puts the multiline key in a file and the passphrase in the env.
    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        Some(run),
    )
    .await
    .unwrap();
    assert!(unreadable.is_empty());
    assert_eq!(environment.len(), 1);
    let variables: Vec<(String, String)> = environment[0]
        .variables
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().to_owned()))
        .collect();
    assert_eq!(
        variables,
        vec![("PROD_BASTION_PASSPHRASE".to_owned(), "key-pass".to_owned())]
    );
    let files: Vec<(String, String)> = environment[0]
        .files
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().to_owned()))
        .collect();
    assert_eq!(
        files,
        vec![("PROD_BASTION_PRIVATE_KEY_FILE".to_owned(), pem.to_owned())]
    );
    let mut scrubbed = environment[0].values.clone();
    scrubbed.sort_unstable();
    let scrubbed: Vec<String> = scrubbed
        .into_iter()
        .map(|value| value.as_str().to_owned())
        .collect();
    assert_eq!(
        scrubbed,
        vec![pem.to_owned(), "key-pass".to_owned()],
        "only the secret fields reach the scrubber"
    );
}

#[tokio::test]
async fn a_replacement_clearing_a_public_field_is_not_refilled_by_defaults() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----";
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "prod-bastion".to_owned(),
                label: "Bastion".to_owned(),
                hint: "Reach the bastion.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.5")),
                    ("port".to_owned(), json!(2200)),
                    ("username".to_owned(), json!("ubuntu")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "private_key".to_owned(),
                    pem.to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let defaults = Some(BTreeMap::from([
        ("host".to_owned(), json!("default-host")),
        ("port".to_owned(), json!(2222)),
    ]));
    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "prod-bastion",
        neha::vault::VaultTemplate::Ssh,
        defaults.clone(),
        Some(entry),
    )
    .await;
    super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "clear-port".to_owned(),
        request,
        None,
        Some(BTreeMap::from([(
            "private_key".to_owned(),
            pem.to_owned().into(),
        )])),
        Some(BTreeMap::from([("port".to_owned(), json!(null))])),
        None,
        false,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the replaced entry");
        let values = view.values.as_ref().expect("the public values");
        assert!(
            !values.contains_key("port"),
            "a cleared field is not refilled by defaults: {values:?}"
        );
        assert_eq!(
            values["host"],
            json!("10.0.1.5"),
            "an existing value wins over the request's default"
        );
        assert_eq!(values["username"], json!("ubuntu"));
    }

    // Without a clearing patch, defaults still fill a key the entry no longer
    // holds.
    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "prod-bastion",
        neha::vault::VaultTemplate::Ssh,
        defaults,
        Some(entry),
    )
    .await;
    super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "default-port".to_owned(),
        request,
        None,
        Some(BTreeMap::from([(
            "private_key".to_owned(),
            pem.to_owned().into(),
        )])),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    let state = space.plane.state.read().unwrap();
    let view = state.vault_entry(entry).expect("the replaced entry");
    let values = view.values.as_ref().expect("the public values");
    assert_eq!(
        values["port"],
        json!(2222),
        "defaults fill an absent optional field"
    );
    assert_eq!(values["host"], json!("10.0.1.5"));
}

#[tokio::test]
async fn a_listing_answers_the_resolved_schema_of_a_builtin_template() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    // A built-in request records its template alone; a browser renders its
    // form from the schema the listing answers.
    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "prod-bastion",
        neha::vault::VaultTemplate::Ssh,
        None,
        None,
    )
    .await;
    let listed = list(&space, owner.id, Some(chat)).await;
    let view = listed["requests"]
        .as_array()
        .expect("the listing names requests")
        .iter()
        .find(|view| view["request"] == json!(request))
        .expect("the waiting request");
    assert_eq!(view["template"], json!("ssh"));
    assert_eq!(
        view["schema"],
        serde_json::to_value(neha::vault::VaultSchema::ssh()).unwrap(),
        "a built-in template answers the shape a form renders"
    );
}

#[tokio::test]
async fn a_saved_builtin_entry_answers_its_resolved_schema() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "prod-bastion".to_owned(),
                label: "Bastion".to_owned(),
                hint: "Reach the bastion.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.5")),
                    ("username".to_owned(), json!("ubuntu")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "private_key".to_owned(),
                    "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----"
                        .to_owned()
                        .into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let listed = list(&space, owner.id, None).await;
    let view = listed["entries"]
        .as_array()
        .expect("the listing names entries")
        .iter()
        .find(|view| view["entry"] == json!(entry))
        .expect("the saved entry");
    assert_eq!(view["template"], json!("ssh"));
    assert_eq!(
        view["schema"],
        serde_json::to_value(neha::vault::VaultSchema::ssh()).unwrap()
    );
}

#[tokio::test]
async fn an_unrelated_append_keeps_a_one_off_value_and_the_run_end_removes_it() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    let submitted = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "ephemeral".to_owned(),
        request,
        Some("sk-one-off-value".to_owned().into()),
        None,
        None,
        None,
        true,
    )
    .await
    .unwrap();
    let entry = answered_entry(&submitted);
    assert_eq!(vault_row_count(&space, entry).await, 1);

    // Any append that does not end the Run leaves the value alone: only the
    // Run's own end deletes it, whoever writes that end.
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    space
        .record(
            Id::new(),
            "vault-used",
            vec![
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(bot),
                    json!({"entry": entry, "bot": bot, "computer": computer}),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        vault_row_count(&space, entry).await,
        1,
        "an ordinary append never deletes a one-off value"
    );
    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        Some(run),
    )
    .await
    .unwrap();
    assert!(unreadable.is_empty());
    assert_eq!(environment.len(), 1, "the entry still reaches its Run");

    space
        .record(
            Id::new(),
            "finish-run",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded"}),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        vault_row_count(&space, entry).await,
        0,
        "the Run's end deletes the one-off row in its own transaction"
    );
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .vault_entry(entry)
            .is_none()
    );
}

#[tokio::test]
async fn deleting_a_bot_removes_its_runs_one_off_values() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    super::super::vault_submit(
        &context.vault_env(),
        &owner,
        Id::new(),
        "ephemeral".to_owned(),
        request,
        Some("sk-one-off-value".to_owned().into()),
        None,
        None,
        None,
        true,
    )
    .await
    .unwrap();
    let entry = space
        .plane
        .state
        .read()
        .unwrap()
        .ephemeral_vault_entries(run)
        .first()
        .map(|view| view.entry)
        .expect("the one-off entry");
    assert_eq!(vault_row_count(&space, entry).await, 1);

    // Give the owner another Primary Bot, so deleting this Bot exercises the
    // same command path a User's delete takes.
    let primary_computer = Id::new();
    let primary = Id::new();
    let primary_chat = Id::new();
    space
        .record(
            Id::new(),
            "vault-other-primary",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": primary_computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/primary-workspace",
                        "name": "Primary Computer",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": primary,
                        "owner": owner.id,
                        "name": "Neha",
                        "computer": primary_computer,
                        "chat": primary_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": primary_chat, "owner": owner.id, "bot": primary}),
                ),
                EventDraft::new(
                    EventKind::UserPrimaryBotSet,
                    Author::User(owner.id),
                    json!({"user": owner.id, "bot": primary}),
                ),
            ],
            json!({}),
        )
        .await;

    // Deleting the Bot ends its active Runs through the same command path a
    // User's delete takes; the sealed row goes with the RunFinished event.
    super::super::execute(
        &context,
        &owner,
        &session,
        Id::new(),
        CommandCall::BotDelete { bot },
    )
    .await
    .expect("the Bot is deleted");
    assert_eq!(
        vault_row_count(&space, entry).await,
        0,
        "the deletion cascade deletes the one-off row"
    );
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .vault_entry(entry)
            .is_none()
    );
}

#[tokio::test]
async fn the_scoped_submit_command_routes_its_value_and_scope() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    let submitted = super::super::execute(
        &context,
        &owner,
        &session,
        Id::new(),
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request,
            value: Some("sk-scoped-value".to_owned().into()),
            secrets: None,
            values: None,
            grant: None,
            ephemeral: true,
        }),
    )
    .await
    .unwrap();
    assert_eq!(submitted.result["ephemeral"], json!(true));
    assert_eq!(
        submitted.events[0].version, 2,
        "a one-off save is a v2 event"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(request).expect("the one-off entry");
        assert_eq!(view.ephemeral_run, Some(run));
        assert_eq!(state.vault_count(owner.id), 0);
    }

    // The older single-value command still answers a single-value request.
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let request = vault_request(&space, owner.clone(), bot, chat, run, "legacy-key", None).await;
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let submitted = super::super::execute(
        &context,
        &owner,
        &session,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "sk-legacy-value".to_owned().into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(submitted.result["entry"], json!(request));
    assert_eq!(submitted.events[0].version, 1, "a legacy save stays v1");
    assert_eq!(
        vault_value(&space, request).await.as_deref(),
        Some("sk-legacy-value")
    );
}

#[test]
fn a_structured_payload_is_scrubbed_one_field_at_a_time() {
    let schema = custom_schema();
    let plaintext = neha::vault::encode_secret_values(
        Some(&schema),
        &BTreeMap::from([
            ("api_key".to_owned(), "sk-api-key-value".to_owned()),
            ("passphrase".to_owned(), "key-pass-phrase".to_owned()),
        ]),
    )
    .unwrap();
    let mut fields = crate::vault::scrub_field_values(Some(&schema), &plaintext).unwrap();
    fields.sort_unstable();
    assert_eq!(fields, vec!["key-pass-phrase", "sk-api-key-value"]);
    assert!(
        !fields
            .iter()
            .any(|value| value.contains('{') || value.contains("api_key")),
        "the JSON envelope is not a secret of its own"
    );

    // The legacy single value and the unreadable payload each keep their
    // meaning: one value, or no field a caller may scrub.
    assert_eq!(
        crate::vault::scrub_field_values(None, "sk-legacy-value").unwrap(),
        vec!["sk-legacy-value"]
    );
    assert!(crate::vault::scrub_field_values(Some(&schema), "not the schema").is_none());

    // A short value is a secret too. The set registers its plain spelling; only
    // the encoded forms need the length floor.
    let pin_schema = neha::vault::VaultSchema::new(
        vec![neha::vault::VaultFieldSpec::secret_text("pin", "PIN")],
        vec!["pin".to_owned()],
    );
    let plaintext = neha::vault::encode_secret_values(
        Some(&pin_schema),
        &BTreeMap::from([("pin".to_owned(), "1234".to_owned())]),
    )
    .unwrap();
    let fields = crate::vault::scrub_field_values(Some(&pin_schema), &plaintext).unwrap();
    assert_eq!(fields, vec!["1234"]);
    let mut builder = crate::vault::SecretSet::builder();
    for value in fields {
        builder.add_secret(&value);
    }
    let scrubber = builder.build();
    let scrubbed = scrubber.scrub_text("the PIN is 1234 today");
    assert!(
        !scrubbed.contains("1234"),
        "a short secret is scrubbed in plain text: {scrubbed}"
    );
}

// ---- Vault command closure: template shapes, the entry limit, and patches ----

/// A `secret`-template save: the one-field built-in shape the UI and CLI
/// create, which records `template: "secret"` and no schema.
fn secret_template_set(name: &str, value: &str) -> VaultSet {
    VaultSet {
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: "Site API key".to_owned(),
        hint: "Use it to call the site.".to_owned(),
        value: None,
        template: Some(neha::vault::VaultTemplate::Secret),
        schema: None,
        values: None,
        secrets: Some(BTreeMap::from([(
            "value".to_owned(),
            value.to_owned().into(),
        )])),
        bots: None,
    }
}

#[tokio::test]
async fn a_secret_template_entry_replaces_through_a_card() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let entry = answered_entry(
        &super::super::vault_set(
            &context.vault_env(),
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_template_set("site-api-key", "sk-template-old"),
        )
        .await
        .unwrap(),
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("the saved entry");
        assert_eq!(view.template, Some(neha::vault::VaultTemplate::Secret));
        assert!(view.schema.is_none());
    }
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("{\"value\":\"sk-template-old\"}")
    );

    // A legacy single-value request replaces the one field the entry seals:
    // the card sends `value`, which the shape wraps as its `value` secret.
    let request = vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        Some(entry),
    )
    .await;
    let replaced = vault_submit(
        &context,
        &owner,
        Id::new(),
        "replace-value".to_owned(),
        request,
        "sk-template-new".to_owned(),
    )
    .await
    .unwrap();
    assert_eq!(replaced.result["entry"], json!(entry));
    assert!(
        replaced.events[0].data.get("values").is_none(),
        "a single-value entry publishes no fields"
    );
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("{\"value\":\"sk-template-new\"}")
    );

    // The same holds when the request names no template at all (the legacy
    // single-value request a Bot still sends): a card whose `secrets` spell the
    // one field replaces it too, and the entry keeps the shape it recorded.
    let request = vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        Some(entry),
    )
    .await;
    let submitted = super::super::vault_submit(
        &context.vault_env(),
        &owner,
        Id::new(),
        "replace-secrets".to_owned(),
        request,
        None,
        Some(BTreeMap::from([(
            "value".to_owned(),
            "sk-template-secret-path".to_owned().into(),
        )])),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert_eq!(submitted.result["entry"], json!(entry));
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("{\"value\":\"sk-template-secret-path\"}")
    );
    let state = space.plane.state.read().unwrap();
    let view = state.vault_entry(entry).expect("the entry keeps its shape");
    assert_eq!(view.template, Some(neha::vault::VaultTemplate::Secret));
    assert!(view.schema.is_none());
}

#[tokio::test]
async fn a_vault_at_its_entry_limit_still_answers_a_grant() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let first = Id::new();
    {
        let mut state = space.plane.state.write().unwrap();
        for index in 0..MAX_VAULT_ENTRIES {
            state.vault.push(VaultView {
                entry: if index == 0 { first } else { Id::new() },
                owner: owner.id,
                kind: VaultKind::Secret,
                name: format!("entry-{index}"),
                label: "Entry".to_owned(),
                hint: "A hint.".to_owned(),
                bots: VaultBots::All,
                template: None,
                schema: None,
                values: None,
                ephemeral_run: None,
                sealed: None,
                seq: Seq::from_i64(1).unwrap(),
            });
        }
    }
    let request = vault_request(&space, owner.clone(), bot, chat, run, "deploy-key", None).await;
    let granted = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "grant-at-limit".to_owned(),
        request,
        None,
        None,
        None,
        Some(neha::surface::VaultGrant {
            entry: first,
            persistent: false,
        }),
        false,
    )
    .await
    .unwrap();
    assert_eq!(granted.result["granted"], json!(true));
    assert_eq!(granted.result["entry"], json!(first));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.vault_count(owner.id), MAX_VAULT_ENTRIES);
    }
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .granted_entry,
        Some(first)
    );
}

#[tokio::test]
async fn a_same_name_one_off_answer_saves_beside_the_held_entry() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let held = answered_entry(
        &super::super::vault_set(
            &context.vault_env(),
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-held-value"),
        )
        .await
        .unwrap(),
    );
    // The Bot asks for a name the owner holds but the Bot may not use, so the
    // request names no replacement.
    let request = vault_request(&space, owner.clone(), bot, chat, run, "site-api-key", None).await;
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .replace,
        None
    );
    // A persistent save under the held name is a conflict before anything is
    // sealed, and the card stays for another answer.
    let cursor = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "submit".to_owned(),
            request,
            "sk-persistent-value".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    assert_eq!(vault_value(&space, request).await, None);
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .pending()
    );
    // The one-off save answers the card and lives only for the Run: the held
    // entry keeps its identifier and its value.
    let submitted = super::super::vault_submit(
        &context.vault_env(),
        &owner,
        Id::new(),
        "ephemeral".to_owned(),
        request,
        Some("sk-one-off-value".to_owned().into()),
        None,
        None,
        None,
        true,
    )
    .await
    .unwrap();
    assert_eq!(submitted.result["ephemeral"], json!(true));
    assert_eq!(answered_entry(&submitted), request);
    {
        let state = space.plane.state.read().unwrap();
        let one_off = state.vault_entry(request).expect("the one-off entry");
        assert_eq!(one_off.ephemeral_run, Some(run));
        assert_eq!(one_off.name, "site-api-key");
        assert_eq!(
            state
                .vault_entry_named(owner.id, "site-api-key")
                .map(|view| view.entry),
            Some(held),
            "the held entry keeps the name"
        );
        assert_eq!(state.vault_count(owner.id), 1);
    }
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .saved
    );
    assert_eq!(
        vault_value(&space, held).await.as_deref(),
        Some("sk-held-value")
    );
    assert_eq!(
        vault_value(&space, request).await.as_deref(),
        Some("sk-one-off-value")
    );
}

#[tokio::test]
async fn a_vault_replace_refuses_a_patch_that_changes_no_secret() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            VaultSet {
                secrets: Some(BTreeMap::from([
                    ("api_key".to_owned(), "sk-acme-erp".to_owned().into()),
                    ("passphrase".to_owned(), "hunter2-pass".to_owned().into()),
                ])),
                ..custom_secret_set("acme-erp", "https://erp.example.test", "sk-acme-erp")
            },
        )
        .await
        .unwrap(),
    );
    let sealed = vault_sealed(&space, entry).expect("the saved generation");
    let cursor = space.plane.store.last_seq().await.unwrap();
    for (fingerprint, patch) in [
        ("empty", BTreeMap::new()),
        (
            "unknown",
            BTreeMap::from([("bogus".to_owned(), "".to_owned().into())]),
        ),
        (
            "public",
            BTreeMap::from([(
                "endpoint".to_owned(),
                "https://other.example.test".to_owned().into(),
            )]),
        ),
    ] {
        let error = refused(
            super::super::vault_replace(
                &context,
                &owner,
                Id::new(),
                fingerprint.to_owned(),
                entry,
                None,
                Some(patch),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{fingerprint}");
    }
    assert_eq!(
        vault_sealed(&space, entry),
        Some(sealed),
        "a refused patch rotates nothing"
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "a refused patch records nothing"
    );

    // An empty value still clears an optional secret; the required fields and
    // the fields the patch does not name stay.
    super::super::vault_replace(
        &context,
        &owner,
        Id::new(),
        "clear-passphrase".to_owned(),
        entry,
        None,
        Some(BTreeMap::from([(
            "passphrase".to_owned(),
            "".to_owned().into(),
        )])),
    )
    .await
    .unwrap();
    let plaintext = vault_value(&space, entry).await.expect("the replacement");
    let decoded: BTreeMap<String, String> = serde_json::from_str(&plaintext).unwrap();
    assert!(!decoded.contains_key("passphrase"));
    assert_eq!(decoded["api_key"], "sk-acme-erp");
}

#[tokio::test]
async fn a_secret_template_entry_rotates_through_the_legacy_value() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_template_set("site-api-key", "sk-template-old"),
        )
        .await
        .unwrap(),
    );
    let replaced = super::super::vault_replace(
        &context,
        &owner,
        Id::new(),
        "rotate".to_owned(),
        entry,
        Some("sk-template-new".to_owned().into()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(replaced.result["entry"], json!(entry));
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("{\"value\":\"sk-template-new\"}")
    );

    // The `secrets` spelling names the same one field.
    super::super::vault_replace(
        &context,
        &owner,
        Id::new(),
        "rotate-secrets".to_owned(),
        entry,
        None,
        Some(BTreeMap::from([(
            "value".to_owned(),
            "sk-template-third".to_owned().into(),
        )])),
    )
    .await
    .unwrap();
    assert_eq!(
        vault_value(&space, entry).await.as_deref(),
        Some("{\"value\":\"sk-template-third\"}")
    );
}

#[tokio::test]
async fn a_replacement_that_would_exceed_the_chosen_bots_is_refused_before_the_append() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let entry = Id::new();
    let chosen: Vec<Id> = (0..64).map(|_| Id::new()).collect();
    space
        .record(
            Id::new(),
            "packed-entry",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner.id),
                    json!({
                        "entry": entry,
                        "owner": owner.id,
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Site API key",
                        "hint": "Use it to call the site.",
                        "bots": {"chosen": chosen},
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let request = vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "site-api-key",
        Some(entry),
    )
    .await;
    let cursor = space.plane.store.last_seq().await.unwrap();
    let error = refused(
        vault_submit(
            &context,
            &owner,
            Id::new(),
            "replace".to_owned(),
            request,
            "sk-new-value".to_owned(),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "the refused replacement writes nothing"
    );
    assert!(
        space
            .plane
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .unwrap()
            .pending(),
        "the card stays for the User to answer"
    );
}

#[tokio::test]
async fn a_one_off_grant_admits_the_entry_only_to_its_run() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let entry = Id::new();
    let request = Id::new();
    let other = Id::new();
    space
        .record(
            Id::new(),
            "vault-one-off-grant",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    json!({
                        "entry": entry,
                        "owner": owner,
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Deploy key",
                        "hint": "Push the release",
                        "bots": {"chosen": [other]},
                        "request": null,
                        "replaced": null,
                    }),
                )
                .acting(owner),
                // The same name is asked for again without a replacement: the
                // owner may reuse the entry or save a one-off beside it.
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({
                        "request": request,
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "call-1",
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Deploy key",
                        "purpose": "Push the release",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::VaultRequestGranted,
                    Author::User(owner),
                    json!({
                        "request": request,
                        "run": run,
                        "entry": entry,
                        "bot": bot,
                        "persistent": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    let list = LoopCall {
        call: "call-list".to_owned(),
        tool: "list_credentials".to_owned(),
        arguments: json!({}),
        ..LoopCall::default()
    };
    assert_eq!(
        recorder.vault(2, &list).await.unwrap(),
        VaultAnswer::Answered(
            "The Vault holds these entries you may use:\n\
             - site-api-key (secret): Deploy key — Push the release\n  env: SITE_API_KEY"
                .to_owned()
        ),
        "a one-off grant admits the entry to this Run"
    );
    let state = space.plane.state.read().unwrap();
    assert!(state.vault_entry(entry).is_some(), "the entry survives");
    assert!(
        state
            .usable_vault_entries(owner, bot, None)
            .iter()
            .all(|view| view.entry != entry),
        "the one-off grant does not admit the entry to the Bot outside its Run"
    );
}

#[tokio::test]
async fn a_no_bots_share_records_a_version_two_event() {
    let (space, owner, _bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    // Saving an entry no Bot may use is a version 2 save even though its shape
    // is the legacy single value: a reader from before the Vault workspace
    // rejects the empty share.
    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set".to_owned(),
        VaultSet {
            bots: Some(VaultBots::Chosen(Vec::new())),
            ..secret_set("sk-live-value")
        },
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    assert_eq!(saved.events[0].version, 2);
    assert_eq!(saved.events[0].data["bots"], json!({"chosen": []}));
    assert!(
        EventKind::VaultSaved
            .check_version(saved.events[0].version, &saved.events[0].data)
            .is_ok()
    );
    assert!(EventKind::VaultSaved.decode(&saved.events[0].data).is_ok());

    // A metadata edit to the empty share is a version 2 update too.
    let updated = super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "update".to_owned(),
        VaultUpdate {
            entry,
            label: Some("No bot key".to_owned()),
            hint: None,
            bots: Some(VaultBots::Chosen(Vec::new())),
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.events[0].version, 2);
    assert_eq!(updated.events[0].data["bots"], json!({"chosen": []}));
    assert!(
        EventKind::VaultUpdated
            .check_version(updated.events[0].version, &updated.events[0].data)
            .is_ok()
    );
    assert!(
        EventKind::VaultUpdated
            .decode(&updated.events[0].data)
            .is_ok()
    );

    // An edit that keeps the recorded empty share is version 2 as well.
    let kept = super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "relabel".to_owned(),
        VaultUpdate {
            entry,
            label: Some("Still no bots".to_owned()),
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kept.events[0].version, 2);
    assert_eq!(kept.events[0].data["bots"], json!({"chosen": []}));
    assert!(EventKind::VaultUpdated.decode(&kept.events[0].data).is_ok());

    // Replacing the value of an entry no Bot may use is version 2 as well.
    let replaced = super::super::vault_replace(
        &context,
        &owner,
        Id::new(),
        "replace".to_owned(),
        entry,
        Some("sk-new-value".to_owned().into()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(replaced.events[0].version, 2);
    assert!(
        EventKind::VaultUpdated
            .check_version(replaced.events[0].version, &replaced.events[0].data)
            .is_ok()
    );
    assert!(
        EventKind::VaultUpdated
            .decode(&replaced.events[0].data)
            .is_ok()
    );

    // A record written before the rule still replays: an empty share at
    // version 1 is accepted and decodes.
    let legacy = json!({
        "entry": Id::new(),
        "owner": owner.id,
        "kind": "secret",
        "name": "site-api-key",
        "label": "Site API key",
        "hint": "Use it to call the site.",
        "bots": {"chosen": []},
        "request": null,
        "replaced": null,
    });
    assert!(EventKind::VaultSaved.check_version(1, &legacy).is_ok());
    assert!(EventKind::VaultSaved.decode(&legacy).is_ok());
}

#[tokio::test]
async fn a_legacy_entry_whose_delivery_names_collide_is_skipped() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let healthy = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set".to_owned(),
            secret_set("sk-healthy-value"),
        )
        .await
        .unwrap(),
    );
    // A record written before the collision rule: a multiline `private_key`
    // delivers under `_PRIVATE_KEY_FILE`, and so does a secret field named
    // `private_key_file`.
    let schema = neha::vault::VaultSchema::new(
        vec![
            neha::vault::VaultFieldSpec::multiline_secret("private_key", "Private key"),
            neha::vault::VaultFieldSpec::secret_text("private_key_file", "Key file"),
        ],
        vec!["private_key".to_owned(), "private_key_file".to_owned()],
    );
    let broken = Id::new();
    let sealed = Id::new();
    let ciphertext = space
        .plane
        .secrets
        .seal_vault_value(
            broken,
            owner.id,
            sealed,
            &neha::vault::encode_secret_values(
                Some(&schema),
                &BTreeMap::from([
                    (
                        "private_key".to_owned(),
                        "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----\n"
                            .to_owned(),
                    ),
                    (
                        "private_key_file".to_owned(),
                        "sk-key-file-value".to_owned(),
                    ),
                ]),
            )
            .unwrap(),
        )
        .unwrap();
    space
        .record_with_vault(
            Id::new(),
            "broken-entry",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner.id),
                    json!({
                        "entry": broken,
                        "owner": owner.id,
                        "kind": "secret",
                        "name": "broken-bastion",
                        "label": "Broken bastion",
                        "hint": "Reach the bastion.",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                        "sealed": sealed,
                        "template": "custom",
                        "schema": schema,
                        "values": {},
                    }),
                )
                .at_version(2)
                .acting(owner.id),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry: broken,
                owner: owner.id,
                sealed,
                ciphertext,
            }],
        )
        .await;

    // The undeliverable entry is left out; the healthy one still arrives.
    let (environment, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        None,
    )
    .await
    .expect("one undeliverable entry must not fail the selection");
    assert_eq!(environment.len(), 1);
    assert_eq!(environment[0].entry, healthy);
    assert_eq!(environment[0].variables[0].0, "SITE_API_KEY");
    assert_eq!(environment[0].values[0], "sk-healthy-value");
    assert!(
        unreadable.is_empty(),
        "a collision is not an unreadable value"
    );
    assert!(
        environment.iter().all(|delivery| delivery.entry != broken),
        "the colliding entry delivers no variables and no files"
    );
}

#[tokio::test]
async fn an_ssh_vault_entry_yields_only_its_public_endpoint_and_auth_material() {
    let (space, owner, bot, _chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let password_entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-ssh".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "prod-bastion".to_owned(),
                label: "Prod bastion".to_owned(),
                hint: "Reach the build host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.5")),
                    ("port".to_owned(), json!(2222)),
                    ("username".to_owned(), json!("ubuntu")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "ssh-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let credential =
        crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "prod-bastion")
            .expect("an SSH credential");
    assert_eq!(credential.entry, password_entry);
    assert_eq!(credential.owner, owner.id);
    assert_eq!(credential.sealed, vault_sealed(&space, password_entry));
    assert_eq!(credential.ephemeral_run, None);
    assert_eq!(credential.host.as_deref(), Some("10.0.1.5"));
    assert_eq!(credential.port, Some(2222));
    assert_eq!(credential.username.as_deref(), Some("ubuntu"));
    assert_eq!(credential.template, Some(neha::vault::VaultTemplate::Ssh));
    assert_eq!(credential.schema, neha::vault::VaultSchema::ssh());
    let auth = crate::vault::ssh_auth_from_credential(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        &crate::vault::VaultSshKeyValidator,
        owner.id,
        bot,
        run,
        password_entry,
    )
    .await
    .expect("SSH auth");
    assert!(
        std::mem::needs_drop::<SshAuthInput>(),
        "the SSH credential clears its strings on drop"
    );
    assert_eq!(
        auth,
        SshAuthInput::Password {
            password: "ssh-password".to_owned(),
        }
    );

    // An entry without a stored port leaves the choice to the caller.
    let no_port = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-ssh-no-port".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "no-port".to_owned(),
                label: "No port".to_owned(),
                hint: "Reach the build host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("build.example.com")),
                    ("username".to_owned(), json!("deploy")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "no-port-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let credential =
        crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "no-port")
            .expect("an SSH credential without a port");
    assert_eq!(credential.entry, no_port);
    assert_eq!(credential.port, None);

    // A port that does not fit the SSH setting is refused, not truncated.
    let _bad_port = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-ssh-bad-port".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "bad-port".to_owned(),
                label: "Bad port".to_owned(),
                hint: "Reach the build host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.6")),
                    ("port".to_owned(), json!(70_000)),
                    ("username".to_owned(), json!("ubuntu")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "bad-port-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let error =
        crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "bad-port")
            .unwrap_err();
    assert!(error.contains("\"port\""), "{error}");

    // A private key is used when both it and a password are stored.
    let pem = neha_ssh::mock::test_support::private_key_pem();
    let key_entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-ssh-key".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "key-bastion".to_owned(),
                label: "Key bastion".to_owned(),
                hint: "Reach the build host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.7")),
                    ("username".to_owned(), json!("key-user")),
                ])),
                secrets: Some(BTreeMap::from([
                    ("private_key".to_owned(), pem.clone().into()),
                    ("password".to_owned(), "ignored-password".to_owned().into()),
                ])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let auth = crate::vault::ssh_auth_from_credential(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        &crate::vault::VaultSshKeyValidator,
        owner.id,
        bot,
        run,
        key_entry,
    )
    .await
    .expect("private key auth");
    assert_eq!(
        auth,
        SshAuthInput::PrivateKey {
            private_key: pem,
            passphrase: None,
        }
    );
}

#[tokio::test]
async fn a_one_off_ssh_entry_shadows_the_persistent_entry_of_the_same_name() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let persistent = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-ssh".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "prod-bastion".to_owned(),
                label: "Prod bastion".to_owned(),
                hint: "Reach the build host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.5")),
                    ("username".to_owned(), json!("ubuntu")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "persistent-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "prod-bastion",
        neha::vault::VaultTemplate::Ssh,
        Some(BTreeMap::from([
            ("host".to_owned(), json!("10.9.0.2")),
            ("port".to_owned(), json!(2200)),
            ("username".to_owned(), json!("deploy")),
        ])),
        None,
    )
    .await;
    let submitted = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "one-off-ssh".to_owned(),
        request,
        None,
        Some(BTreeMap::from([(
            "password".to_owned(),
            "one-off-password".to_owned().into(),
        )])),
        None,
        None,
        true,
    )
    .await
    .unwrap();
    let ephemeral = answered_entry(&submitted);
    assert_ne!(ephemeral, persistent);

    let credential =
        crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "prod-bastion")
            .expect("the one-off credential shadows the persistent entry");
    assert_eq!(credential.entry, ephemeral);
    assert_eq!(credential.ephemeral_run, Some(run));
    assert_eq!(credential.host.as_deref(), Some("10.9.0.2"));
    assert_eq!(credential.port, Some(2200));
    assert_eq!(credential.username.as_deref(), Some("deploy"));
    let auth = crate::vault::ssh_auth_from_credential(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        &crate::vault::VaultSshKeyValidator,
        owner.id,
        bot,
        run,
        ephemeral,
    )
    .await
    .expect("the one-off credential's auth");
    assert_eq!(
        auth,
        SshAuthInput::Password {
            password: "one-off-password".to_owned(),
        }
    );

    // The persistent entry is still usable on its own.
    let auth = crate::vault::ssh_auth_from_credential(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        &crate::vault::VaultSshKeyValidator,
        owner.id,
        bot,
        run,
        persistent,
    )
    .await
    .expect("the persistent credential's auth");
    assert_eq!(
        auth,
        SshAuthInput::Password {
            password: "persistent-password".to_owned(),
        }
    );
}

#[tokio::test]
async fn only_ssh_shaped_vault_entries_can_back_an_ssh_computer() {
    let (space, owner, bot, _chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();

    // A legacy single-value secret has no SSH schema.
    let _plain = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-plain".to_owned(),
            secret_set("not-an-ssh-key"),
        )
        .await
        .unwrap(),
    );
    crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "site-api-key")
        .unwrap_err();

    // The built-in database template has host, username, and password fields,
    // but it is not an SSH credential.
    let _database = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-db".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "app-database".to_owned(),
                label: "App database".to_owned(),
                hint: "Connect to the app database.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Database),
                schema: None,
                values: Some(BTreeMap::from([
                    ("engine".to_owned(), json!("postgres")),
                    ("host".to_owned(), json!("db.example.com")),
                    ("port".to_owned(), json!(5432)),
                    ("database".to_owned(), json!("app")),
                    ("username".to_owned(), json!("app")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "db-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "app-database")
        .unwrap_err();

    // A custom schema with only a passphrase secret signs in to nothing.
    let passphrase_schema = neha::vault::VaultSchema::new(
        vec![
            neha::vault::VaultFieldSpec::text("host", "Host"),
            neha::vault::VaultFieldSpec::text("username", "Username"),
            neha::vault::VaultFieldSpec::secret_text("passphrase", "Key passphrase"),
        ],
        vec!["host".to_owned(), "username".to_owned()],
    );
    let _passphrase_only = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-passphrase".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "passphrase-only".to_owned(),
                label: "Passphrase only".to_owned(),
                hint: "Reach the host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Custom),
                schema: Some(Box::new(passphrase_schema)),
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.8")),
                    ("username".to_owned(), json!("ada")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "passphrase".to_owned(),
                    "only-a-passphrase".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let error = crate::vault::usable_ssh_credential(
        &space.plane.state,
        owner.id,
        bot,
        run,
        "passphrase-only",
    )
    .unwrap_err();
    assert!(!error.contains("only-a-passphrase"));

    // A custom schema declaring host, username, and a password secret is
    // accepted and exposes only its public fields.
    let custom_schema = neha::vault::VaultSchema::new(
        vec![
            neha::vault::VaultFieldSpec::text("host", "Host"),
            neha::vault::VaultFieldSpec::text("username", "Username"),
            neha::vault::VaultFieldSpec::secret_text("password", "Password"),
        ],
        vec!["host".to_owned(), "username".to_owned()],
    );
    let custom = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-custom".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "custom-ssh".to_owned(),
                label: "Custom SSH".to_owned(),
                hint: "Reach the server.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Custom),
                schema: Some(Box::new(custom_schema.clone())),
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.9")),
                    ("username".to_owned(), json!("grace")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "custom-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let credential =
        crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "custom-ssh")
            .expect("a custom SSH schema");
    assert_eq!(credential.entry, custom);
    assert_eq!(
        credential.template,
        Some(neha::vault::VaultTemplate::Custom)
    );
    assert_eq!(credential.schema, custom_schema);
    assert_eq!(credential.host.as_deref(), Some("10.0.1.9"));
    assert_eq!(credential.port, None);
    assert_eq!(credential.username.as_deref(), Some("grace"));

    // A schema declaring auth fields but storing only a passphrase fails when
    // its auth material is opened.
    let passphrase_auth_schema = neha::vault::VaultSchema::new(
        vec![
            neha::vault::VaultFieldSpec::text("host", "Host"),
            neha::vault::VaultFieldSpec::text("username", "Username"),
            neha::vault::VaultFieldSpec::secret_text("private_key", "Private key"),
            neha::vault::VaultFieldSpec::secret_text("password", "Password"),
            neha::vault::VaultFieldSpec::secret_text("passphrase", "Key passphrase"),
        ],
        vec!["host".to_owned(), "username".to_owned()],
    );
    let no_auth = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-no-auth".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "no-auth".to_owned(),
                label: "No auth".to_owned(),
                hint: "Reach the server.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Custom),
                schema: Some(Box::new(passphrase_auth_schema)),
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.10")),
                    ("username".to_owned(), json!("linus")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "passphrase".to_owned(),
                    "only-a-passphrase".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let error = crate::vault::ssh_auth_from_credential(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        &crate::vault::VaultSshKeyValidator,
        owner.id,
        bot,
        run,
        no_auth,
    )
    .await
    .unwrap_err();
    assert!(!error.contains("only-a-passphrase"));

    let error =
        crate::vault::usable_ssh_credential(&space.plane.state, owner.id, bot, run, "missing")
            .unwrap_err();
    assert!(!error.is_empty());
}

#[tokio::test]
async fn ssh_create_target_resolves_the_vault_endpoint_and_refuses_conflicts() {
    let (space, owner, bot, _chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let entry = answered_entry(
        &super::super::vault_set(
            &context,
            &owner,
            Id::new(),
            "set-ssh-target".to_owned(),
            VaultSet {
                kind: VaultKind::Secret,
                name: "prod-bastion".to_owned(),
                label: "Prod bastion".to_owned(),
                hint: "Reach the build host.".to_owned(),
                value: None,
                template: Some(neha::vault::VaultTemplate::Ssh),
                schema: None,
                values: Some(BTreeMap::from([
                    ("host".to_owned(), json!("10.0.1.5")),
                    ("port".to_owned(), json!(2222)),
                    ("username".to_owned(), json!("ubuntu")),
                ])),
                secrets: Some(BTreeMap::from([(
                    "password".to_owned(),
                    "ssh-password".to_owned().into(),
                )])),
                bots: None,
            },
        )
        .await
        .unwrap(),
    );
    let arguments =
        |host: Option<&str>, port: Option<u16>, username: Option<&str>, workspace: Option<&str>| {
            neha_loop::tools::AddSshComputerArguments {
                name: " Build Box ".to_owned(),
                credential: "prod-bastion".to_owned(),
                host: host.map(str::to_owned),
                port,
                username: username.map(str::to_owned),
                workspace: workspace.map(str::to_owned),
                sharing: neha::record::ComputerSharing::Shared,
                read_only: false,
            }
        };
    let target = neha_bot::run::ssh_plan::ssh_create_target(
        &space.plane.state,
        owner.id,
        bot,
        run,
        &arguments(None, None, None, None),
    )
    .expect("the omitted endpoint comes from the Vault entry");
    assert_eq!(target.entry, entry);
    assert_eq!(target.ephemeral_run, None);
    assert_eq!(target.name, "Build Box");
    assert_eq!(target.host, "10.0.1.5");
    assert_eq!(target.port, 2222);
    assert_eq!(target.username, "ubuntu");
    assert_eq!(target.workspace, "");

    let explicit = neha_bot::run::ssh_plan::ssh_create_target(
        &space.plane.state,
        owner.id,
        bot,
        run,
        &arguments(
            Some(" 10.0.1.5 "),
            Some(2222),
            Some(" ubuntu "),
            Some(" /srv/work/ "),
        ),
    )
    .expect("an agreeing explicit endpoint is accepted");
    assert_eq!(explicit.host, "10.0.1.5");
    assert_eq!(explicit.port, 2222);
    assert_eq!(explicit.username, "ubuntu");
    assert_eq!(explicit.workspace, "/srv/work");

    for (host, port, username, workspace) in [
        (Some("10.0.1.6"), None, None, None),
        (None, Some(2223), None, None),
        (None, None, Some("root"), None),
        (None, None, None, Some("relative/work")),
    ] {
        neha_bot::run::ssh_plan::ssh_create_target(
            &space.plane.state,
            owner.id,
            bot,
            run,
            &arguments(host, port, username, workspace),
        )
        .unwrap_err();
    }
    let mut empty = arguments(None, None, None, None);
    empty.name = "   ".to_owned();
    neha_bot::run::ssh_plan::ssh_create_target(&space.plane.state, owner.id, bot, run, &empty)
        .unwrap_err();
    let mut long = arguments(None, None, None, None);
    long.name = "x".repeat(65);
    neha_bot::run::ssh_plan::ssh_create_target(&space.plane.state, owner.id, bot, run, &long)
        .unwrap_err();
}

#[tokio::test]
async fn ssh_create_preflight_refuses_restricted_egress_before_any_card() {
    let (mut space, owner, bot, _chat, run, _command) = vault_space().await;
    let entry = {
        let context = space.context();
        answered_entry(
            &super::super::vault_set(
                &context.vault_env(),
                &owner,
                Id::new(),
                "set-ssh-policy".to_owned(),
                VaultSet {
                    kind: VaultKind::Secret,
                    name: "prod-bastion".to_owned(),
                    label: "Prod bastion".to_owned(),
                    hint: "Reach the build host.".to_owned(),
                    value: None,
                    template: Some(neha::vault::VaultTemplate::Ssh),
                    schema: None,
                    values: Some(BTreeMap::from([
                        ("host".to_owned(), json!("127.0.0.1")),
                        ("port".to_owned(), json!(2222)),
                        ("username".to_owned(), json!("tester")),
                    ])),
                    secrets: Some(BTreeMap::from([(
                        "password".to_owned(),
                        "ssh-password".to_owned().into(),
                    )])),
                    bots: None,
                },
            )
            .await
            .unwrap(),
        )
    };
    let target = neha_bot::run::ssh_plan::ssh_create_target(
        &space.plane.state,
        owner.id,
        bot,
        run,
        &neha_loop::tools::AddSshComputerArguments {
            name: "Build Box".to_owned(),
            credential: "prod-bastion".to_owned(),
            host: None,
            port: None,
            username: None,
            workspace: None,
            sharing: neha::record::ComputerSharing::Shared,
            read_only: false,
        },
    )
    .expect("a target resolved from the Vault entry");
    assert_eq!(target.entry, entry);

    space.update_config(|config| config.policy.security.allow_private_endpoints = false);
    let private_refused = {
        let context = space.context();
        let ssh = neha_ssh::SshPool::new(
            space.plane.secrets.clone(),
            neha_ssh::SshEgress::of(&context.config().policy.security),
        );
        crate::commands::bot_ports::preflight_ssh_create(
            &ssh,
            &context.config().policy.security,
            &target,
        )
        .await
        .unwrap_err()
    };
    assert!(!private_refused.to_string().is_empty());
    let proxy_refused = {
        let context = space.context();
        let ssh = neha_ssh::SshPool::new(
            space.plane.secrets.clone(),
            neha_ssh::SshEgress {
                allow_private: false,
                allowlist: std::sync::Arc::from([]),
                proxy_delegated: true,
            },
        );
        crate::commands::bot_ports::preflight_ssh_create(
            &ssh,
            &context.config().policy.security,
            &target,
        )
        .await
        .unwrap_err()
    };
    assert!(!proxy_refused.to_string().is_empty());
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            state
                .computers
                .values()
                .all(|computer| computer.kind != "ssh"),
            "a refused preflight records no SSH Computer"
        );
    }
    assert!(
        space
            .plane
            .store
            .reader()
            .pending_approvals(None, false)
            .await
            .unwrap()
            .is_empty(),
        "a refused preflight raises no approval card"
    );
}

#[tokio::test]
async fn a_summary_carrying_a_vault_secret_is_dropped_from_recorded_events() {
    use neha::record::EventKind;
    use neha_loop::model::ReasoningCapture;
    use neha_loop::{Dispatched, McpIdentity, Recorder as _};

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let secret = "sk-summary-secret";
    save_runtime_entry(&space, owner, Id::new(), "summary-key", secret).await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    );
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.reasoning_redactor = Some(&redactor);

    // A summary that matches a Vault value is dropped, leaving the command.
    let shell_action = Id::new();
    recorder
        .action_started(
            1,
            shell_action,
            neha_loop::tools::SHELL.to_owned(),
            json!({"command": "echo hi", "summary": format!("checking {secret}")}),
            &Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    // A process label that matches is dropped the same way.
    let process_action = Id::new();
    recorder
        .action_started(
            1,
            process_action,
            neha_loop::tools::PROCESS_START.to_owned(),
            json!({
                "command": "sleep 1",
                "background": true,
                "label": format!("waiting {secret}"),
            }),
            &Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    // A summary with control/bidi text but no secret is cleaned and kept.
    let cleaned_action = Id::new();
    recorder
        .action_started(
            1,
            cleaned_action,
            neha_loop::tools::SHELL.to_owned(),
            json!({"command": "echo clean", "summary": "  checking\n\u{202e}state  "}),
            &Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    // An MCP server's own `summary` argument is never rewritten.
    let mcp_action = Id::new();
    let server = Id::new();
    recorder
        .action_started(
            1,
            mcp_action,
            "search".to_owned(),
            json!({"query": "docs", "summary": "server\nsummary"}),
            &Dispatched {
                script: None,
                mcp: Some(McpIdentity {
                    server,
                    tool: "search".to_owned(),
                }),
                computer: None,
                effective_arguments: None,
                approved_http_origin: None,
            },
            &[],
        )
        .await
        .unwrap();

    // The reply's recorded calls get the same cleaning on their event copy.
    let shell_call = LoopCall {
        call: "call-1".to_owned(),
        tool: neha_loop::tools::SHELL.to_owned(),
        arguments: json!({"command": "echo hi", "summary": format!("checking {secret}")}),
        ..LoopCall::default()
    };
    let process_call = LoopCall {
        call: "call-2".to_owned(),
        tool: neha_loop::tools::PROCESS_START.to_owned(),
        arguments: json!({
            "command": "sleep 1",
            "background": true,
            "label": format!("waiting {secret}"),
        }),
        ..LoopCall::default()
    };
    let mcp_reply_call = LoopCall {
        call: "call-3".to_owned(),
        tool: "search".to_owned(),
        server: Some(server),
        arguments: json!({"query": "docs", "summary": "server\nsummary"}),
        ..LoopCall::default()
    };
    recorder
        .reply(
            1,
            Some("answer".to_owned()),
            None::<ReasoningCapture>,
            vec![
                shell_call.clone(),
                process_call.clone(),
                mcp_reply_call.clone(),
            ],
            neha::usage::Usage::default(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
        .unwrap();

    // An approval card's recorded arguments drop the same secret summary.
    let rule = Id::new();
    space
        .record(
            Id::new(),
            "ask-shell-rule",
            vec![
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner),
                    json!({
                        "rule": rule,
                        "bot": bot,
                        "user": owner,
                        "effect": "ask",
                        "tool": neha_loop::tools::SHELL,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    recorder
        .call_index
        .remember(2, std::slice::from_ref(&shell_call));
    assert!(matches!(
        recorder
            .approve(2, &shell_call, Id::new(), &[], false)
            .await
            .unwrap(),
        neha_loop::Authorization::Wait(_)
    ));

    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .unwrap()
        .events;
    let find_action = |action: Id| {
        events
            .iter()
            .find(|event| {
                event.kind == EventKind::ActionStarted && event.data["action"] == json!(action)
            })
            .expect("the action is recorded")
    };
    let shell = find_action(shell_action);
    assert_eq!(shell.data["arguments"], json!({"command": "echo hi"}));
    assert!(!shell.data.to_string().contains(secret));
    let process = find_action(process_action);
    assert_eq!(
        process.data["arguments"],
        json!({"command": "sleep 1", "background": true})
    );
    assert!(!process.data.to_string().contains(secret));
    let cleaned = find_action(cleaned_action);
    assert_eq!(
        cleaned.data["arguments"],
        json!({"command": "echo clean", "summary": "checking state"})
    );
    let mcp = find_action(mcp_action);
    assert_eq!(mcp.data["server"], json!(server));
    assert_eq!(
        mcp.data["arguments"],
        json!({"query": "docs", "summary": "server\nsummary"})
    );

    let reply = events
        .iter()
        .find(|event| event.kind == EventKind::RunReply)
        .expect("the reply is recorded");
    assert!(
        !reply.data.to_string().contains(secret),
        "the reply carries no secret summary or label"
    );
    let calls = reply.data["calls"].as_array().unwrap();
    let call = |id: &str| {
        calls
            .iter()
            .find(|call| call["call"] == json!(id))
            .expect("the call is recorded")
    };
    assert_eq!(call("call-1")["arguments"], json!({"command": "echo hi"}));
    assert_eq!(
        call("call-2")["arguments"],
        json!({"command": "sleep 1", "background": true})
    );
    assert_eq!(
        call("call-3")["arguments"],
        json!({"query": "docs", "summary": "server\nsummary"})
    );

    let approval = events
        .iter()
        .find(|event| event.kind == EventKind::ApprovalRequested)
        .expect("the approval card is recorded");
    assert_eq!(approval.data["arguments"], json!({"command": "echo hi"}));
    assert!(
        !approval.data.to_string().contains(secret),
        "the waiting card carries no secret summary"
    );

    use neha::surface::{CommandCall, RunTrace};
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "cli".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let owner_account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let shown = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::RunShow { run },
    )
    .await
    .unwrap()
    .result;
    assert!(!shown.to_string().contains(secret));
    let shown_action = |action: Id| {
        shown["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == json!(action))
            .unwrap_or_else(|| panic!("action {action} is shown"))
    };
    assert_eq!(shown_action(shell_action)["summary"], json!("echo hi"));
    assert_eq!(
        shown_action(cleaned_action)["summary"],
        json!("checking state")
    );
    assert!(
        shown_action(process_action).get("summary").is_none(),
        "a dropped process label falls back to no summary, not the secret"
    );

    let trace = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::RunTrace(RunTrace {
            run,
            step_cursor: None,
            action_cursor: None,
            direction: None,
            limit: None,
            include_internal: false,
        }),
    )
    .await
    .unwrap()
    .result;
    assert!(!trace.to_string().contains(secret));
    let trace_actions = trace["steps"][0]["actions"].as_array().unwrap();
    let traced = |action: Id| {
        trace_actions
            .iter()
            .find(|item| item["action"] == json!(action))
            .unwrap_or_else(|| panic!("action {action} is traced"))
    };
    assert_eq!(traced(shell_action)["summary"], json!("echo hi"));
    assert_eq!(traced(cleaned_action)["summary"], json!("checking state"));
}

#[tokio::test]
async fn a_process_start_label_with_a_vault_secret_is_scrubbed_before_dispatch() {
    use neha::record::EventKind;
    use neha::surface::{
        BackgroundProcessList, BackgroundProcessListResult, CommandCall, RunTrace,
    };
    use neha_loop::{Dispatched, Recorder as _};

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let secret = "sk-process-label-secret";
    save_runtime_entry(&space, owner, Id::new(), "process-label-key", secret).await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let workspace = tempfile::tempdir().unwrap();
    let manager = space.plane.local_process_manager(computer);
    let local = neha_computer::LocalRuntime::new(workspace.path())
        .unwrap()
        .with_process_manager(Arc::clone(&manager));
    let mut runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    runtime.inner = Arc::new(crate::commands::runs::RunRuntime::Managed(local));
    runtime.plane = Some(&space.plane);
    runtime.deps = Some(space.deps());

    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    );
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.reasoning_redactor = Some(&redactor);

    let secret_arguments = json!({
        "command": "sleep 30",
        "background": true,
        "label": format!("waiting {secret}"),
    });
    let action = Id::new();
    recorder
        .action_started(
            1,
            action,
            neha_loop::tools::PROCESS_START.to_owned(),
            secret_arguments.clone(),
            &Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    recorder
        .reply(
            1,
            Some("starting".to_owned()),
            None,
            vec![LoopCall {
                call: "call-1".to_owned(),
                tool: neha_loop::tools::PROCESS_START.to_owned(),
                arguments: secret_arguments,
                ..LoopCall::default()
            }],
            neha::usage::Usage::default(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
        )
        .await
        .unwrap();

    // The real runtime receives the Model's raw ProcessCall, as the loop
    // dispatches it, and must sanitize the label before the process manager.
    let started = runtime
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: "sleep 30".to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 0,
                background: true,
                label: Some(format!("waiting {secret}")),
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        started.status,
        neha_computer::ActionStatus::Succeeded,
        "{started:?}"
    );
    let started_reply: neha_computer::ProcessReply =
        serde_json::from_str(&started.output.text).expect("the manager start reply");
    let row = space
        .plane
        .store
        .processes()
        .background_process(computer, started_reply.session.clone())
        .await
        .unwrap()
        .expect("the background row is recorded");
    assert_eq!(row.label, "", "a secret label is dropped from the row");
    assert!(!row.label.contains(secret));
    let manager_list = manager
        .list_for(
            &bot.to_string(),
            &run.to_string(),
            Some(&row.owner_key),
            false,
        )
        .await;
    let manager_session = manager_list
        .sessions
        .iter()
        .find(|session| session.session == started_reply.session)
        .expect("the manager lists the session");
    assert_eq!(
        manager_session.label, None,
        "the manager never receives the secret label"
    );
    assert!(
        !serde_json::to_string(&manager_list)
            .unwrap()
            .contains(secret)
    );

    // A legal label is cleaned and preserved.
    let cleaned = runtime
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: "sleep 30".to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 0,
                background: true,
                label: Some("  checking\nbuild\u{202e}  ".to_owned()),
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        cleaned.status,
        neha_computer::ActionStatus::Succeeded,
        "{cleaned:?}"
    );
    let cleaned_reply: neha_computer::ProcessReply =
        serde_json::from_str(&cleaned.output.text).expect("the manager start reply");
    let cleaned_row = space
        .plane
        .store
        .processes()
        .background_process(computer, cleaned_reply.session.clone())
        .await
        .unwrap()
        .expect("the second background row is recorded");
    assert_eq!(cleaned_row.label, "checking build");
    let cleaned_list = manager
        .list_for(
            &bot.to_string(),
            &run.to_string(),
            Some(&cleaned_row.owner_key),
            false,
        )
        .await;
    assert_eq!(
        cleaned_list
            .sessions
            .iter()
            .find(|session| session.session == cleaned_reply.session)
            .unwrap()
            .label
            .as_deref(),
        Some("checking build")
    );
    let listed_result = runtime
        .run_process(None, neha_computer::ProcessCall::List)
        .await;
    assert_eq!(
        listed_result.status,
        neha_computer::ActionStatus::Succeeded,
        "{listed_result:?}"
    );
    assert!(!listed_result.output.text.contains(secret));
    assert!(listed_result.output.text.contains("checking build"));

    // A foreground start is sanitized by the same path.
    let foreground = runtime
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: "sleep 30".to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 0,
                background: false,
                label: Some(format!("job {secret}")),
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        foreground.status,
        neha_computer::ActionStatus::Succeeded,
        "{foreground:?}"
    );
    let foreground_reply: neha_computer::ProcessReply =
        serde_json::from_str(&foreground.output.text).expect("the manager start reply");
    let foreground_list = manager
        .list_for(&bot.to_string(), &run.to_string(), None, false)
        .await;
    let foreground_session = foreground_list
        .sessions
        .iter()
        .find(|session| session.session == foreground_reply.session)
        .expect("the manager lists the foreground session");
    assert_eq!(foreground_session.label, None);
    assert!(
        !serde_json::to_string(&foreground_list)
            .unwrap()
            .contains(secret)
    );

    // Recorded events, run_show, run_trace, and the process list carry no
    // secret label and fall back cleanly.
    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .unwrap()
        .events;
    let recorded_action = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ActionStarted && event.data["action"] == json!(action)
        })
        .expect("the action is recorded");
    assert_eq!(
        recorded_action.data["arguments"],
        json!({"command": "sleep 30", "background": true})
    );
    assert!(!recorded_action.data.to_string().contains(secret));
    let recorded_reply = events
        .iter()
        .find(|event| event.kind == EventKind::RunReply)
        .expect("the reply is recorded");
    assert!(!recorded_reply.data.to_string().contains(secret));

    let session = crate::identity::Session {
        id: Id::new(),
        kind: "cli".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let owner_account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let shown = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::RunShow { run },
    )
    .await
    .unwrap()
    .result;
    assert!(!shown.to_string().contains(secret));
    assert!(
        shown["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == json!(action))
            .unwrap()
            .get("summary")
            .is_none(),
        "the dropped process label yields no summary"
    );
    let trace = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::RunTrace(RunTrace {
            run,
            step_cursor: None,
            action_cursor: None,
            direction: None,
            limit: None,
            include_internal: false,
        }),
    )
    .await
    .unwrap()
    .result;
    assert!(!trace.to_string().contains(secret));
    let listed = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .result;
    assert!(!listed.to_string().contains(secret));
    let listed: BackgroundProcessListResult = serde_json::from_value(listed).unwrap();
    let item = |session_id: &str| {
        listed
            .sessions
            .iter()
            .find(|item| item.session_id == session_id)
            .expect("the process list shows the background session")
    };
    assert!(item(&started_reply.session).label.is_none());
    assert_eq!(
        item(&cleaned_reply.session).label.as_deref(),
        Some("checking build")
    );

    // Stop the started sessions so no child outlives the test.
    for session_id in [
        started_reply.session,
        cleaned_reply.session,
        foreground_reply.session,
    ] {
        let stopped = runtime
            .run_process(
                None,
                neha_computer::ProcessCall::Stop {
                    session: session_id,
                },
            )
            .await;
        assert_eq!(
            stopped.status,
            neha_computer::ActionStatus::Succeeded,
            "{stopped:?}"
        );
    }
}

#[tokio::test]
async fn payment_card_commands_derive_metadata_forbid_spoofing_and_skip_shell_env() {
    let (space, owner, bot, _chat, _run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();

    // Client-supplied derived card fields (`brand`, `last4`) are rejected on `vault_set`.
    let spoofed = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set-card-spoofed".to_owned(),
        neha::surface::VaultSet {
            kind: neha::vault::VaultKind::Secret,
            name: "travel-card".to_owned(),
            label: "Travel".to_owned(),
            hint: String::new(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Card),
            schema: None,
            values: Some(BTreeMap::from([
                ("exp_month".to_owned(), json!(8)),
                ("exp_year".to_owned(), json!(2028)),
                ("brand".to_owned(), json!("FakeBrand")),
                ("last4".to_owned(), json!("0000")),
            ])),
            secrets: Some(BTreeMap::from([
                (
                    "card_number".to_owned(),
                    "4242 4242 4242 4242".to_owned().into(),
                ),
                ("cvv".to_owned(), "123".to_owned().into()),
            ])),
            bots: Some(neha::vault::VaultBots::Chosen(vec![bot])),
        },
    )
    .await;
    assert!(
        spoofed.is_err(),
        "vault_set must reject client-supplied brand/last4"
    );

    // Saving a card with an empty hint derives brand/last4 and omits shell env vars.
    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set-card".to_owned(),
        neha::surface::VaultSet {
            kind: neha::vault::VaultKind::Secret,
            name: "travel-card".to_owned(),
            label: "Travel".to_owned(),
            hint: String::new(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Card),
            schema: None,
            values: Some(BTreeMap::from([
                ("exp_month".to_owned(), json!(8)),
                ("exp_year".to_owned(), json!(2028)),
            ])),
            secrets: Some(BTreeMap::from([
                (
                    "card_number".to_owned(),
                    "4242 4242 4242 4242".to_owned().into(),
                ),
                ("cvv".to_owned(), "123".to_owned().into()),
            ])),
            bots: Some(neha::vault::VaultBots::Chosen(vec![bot])),
        },
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("card entry exists");
        assert_eq!(view.template, Some(neha::vault::VaultTemplate::Card));
        assert_eq!(view.hint, "");
        assert!(
            view.variables().is_empty(),
            "cards must expose no shell env variables"
        );
        let values = view.values.as_ref().expect("card public values");
        assert_eq!(values.get("brand"), Some(&json!("Visa")));
        assert_eq!(values.get("last4"), Some(&json!("4242")));
    }

    // Shell delivery excludes the payment card completely.
    let (env, unreadable) = super::super::secret_environment(
        space.plane.store.backend(),
        &space.plane.state,
        space.plane.secrets.as_ref(),
        owner.id,
        bot,
        None,
    )
    .await
    .unwrap();
    assert!(env.is_empty());
    assert!(unreadable.is_empty());

    // Direct patches to derived metadata are refused; expiry updates work.
    assert!(
        super::super::vault_update(
            &context,
            &owner,
            Id::new(),
            "spoof-brand".to_owned(),
            neha::surface::VaultUpdate {
                entry,
                label: None,
                hint: None,
                bots: None,
                values: Some(BTreeMap::from([("brand".to_owned(), json!("Amex"))])),
                expected_bots: None,
            },
        )
        .await
        .is_err()
    );
    super::super::vault_update(
        &context,
        &owner,
        Id::new(),
        "update-expiry".to_owned(),
        neha::surface::VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: None,
            values: Some(BTreeMap::from([
                ("exp_month".to_owned(), json!(11)),
                ("exp_year".to_owned(), json!(2030)),
            ])),
            expected_bots: None,
        },
    )
    .await
    .unwrap();

    // Replacing card_number re-derives brand and last4 in the updated entry.
    super::super::vault_replace(
        &context,
        &owner,
        Id::new(),
        "replace-card".to_owned(),
        entry,
        None,
        Some(BTreeMap::from([(
            "card_number".to_owned(),
            "5555-5555-5555-4444".to_owned().into(),
        )])),
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let view = state.vault_entry(entry).expect("card entry exists");
        let values = view.values.as_ref().expect("card public values");
        assert_eq!(values.get("brand"), Some(&json!("Mastercard")));
        assert_eq!(values.get("last4"), Some(&json!("4444")));
        assert_eq!(values.get("exp_month"), Some(&json!(11)));
        assert_eq!(values.get("exp_year"), Some(&json!(2030)));
    }
}

#[tokio::test]
async fn a_new_entry_clearing_a_public_field_is_not_refilled_by_defaults() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();
    let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----";
    let defaults = Some(BTreeMap::from([
        ("host".to_owned(), json!("10.0.1.5")),
        ("port".to_owned(), json!(2222)),
        ("username".to_owned(), json!("ubuntu")),
    ]));

    // A persistent new entry clearing an optional defaulted field keeps it
    // absent instead of letting request defaults put it back.
    let persistent_request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "prod-bastion",
        neha::vault::VaultTemplate::Ssh,
        defaults.clone(),
        None,
    )
    .await;
    let persistent = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "clear-new-persistent".to_owned(),
        persistent_request,
        None,
        Some(BTreeMap::from([(
            "private_key".to_owned(),
            pem.to_owned().into(),
        )])),
        Some(BTreeMap::from([("port".to_owned(), json!(null))])),
        None,
        false,
    )
    .await
    .unwrap();
    let persistent_entry = answered_entry(&persistent);
    {
        let state = space.plane.state.read().unwrap();
        let view = state
            .vault_entry(persistent_entry)
            .expect("the saved entry");
        let values = view.values.as_ref().expect("public values");
        assert_eq!(values["host"], json!("10.0.1.5"));
        assert_eq!(values["username"], json!("ubuntu"));
        assert!(
            !values.contains_key("port"),
            "cleared optional default must stay absent on persistent submit: {values:?}"
        );
    }

    // An ephemeral new entry follows the same rule.
    let ephemeral_request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "ephemeral-bastion",
        neha::vault::VaultTemplate::Ssh,
        defaults.clone(),
        None,
    )
    .await;
    let ephemeral = super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "clear-new-ephemeral".to_owned(),
        ephemeral_request,
        None,
        Some(BTreeMap::from([(
            "private_key".to_owned(),
            pem.to_owned().into(),
        )])),
        Some(BTreeMap::from([("port".to_owned(), json!(null))])),
        None,
        true,
    )
    .await
    .unwrap();
    let ephemeral_entry = answered_entry(&ephemeral);
    {
        let state = space.plane.state.read().unwrap();
        let view = state
            .vault_entry(ephemeral_entry)
            .expect("the ephemeral entry");
        let values = view.values.as_ref().expect("public values");
        assert_eq!(values["host"], json!("10.0.1.5"));
        assert_eq!(values["username"], json!("ubuntu"));
        assert!(
            !values.contains_key("port"),
            "cleared optional default must stay absent on ephemeral submit: {values:?}"
        );
    }

    // Clearing a required defaulted field is rejected instead of refilled.
    let required_request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "required-bastion",
        neha::vault::VaultTemplate::Ssh,
        defaults,
        None,
    )
    .await;
    let error = refused(
        super::super::vault_submit(
            &context,
            &owner,
            Id::new(),
            "clear-required".to_owned(),
            required_request,
            None,
            Some(BTreeMap::from([(
                "private_key".to_owned(),
                pem.to_owned().into(),
            )])),
            Some(BTreeMap::from([("host".to_owned(), json!(null))])),
            None,
            false,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn a_card_replacement_derives_new_brand_and_last4_and_clears_defaulted_fields() {
    let (space, owner, bot, chat, run, _command) = vault_space().await;
    let context = space.context();
    let context = context.vault_env();

    let saved = super::super::vault_set(
        &context,
        &owner,
        Id::new(),
        "set-visa-card".to_owned(),
        neha::surface::VaultSet {
            kind: neha::vault::VaultKind::Secret,
            name: "travel-card".to_owned(),
            label: "Travel".to_owned(),
            hint: String::new(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Card),
            schema: None,
            values: Some(BTreeMap::from([
                ("exp_month".to_owned(), json!(8)),
                ("exp_year".to_owned(), json!(2028)),
                ("cardholder_name".to_owned(), json!("Ada Lovelace")),
                ("billing_city".to_owned(), json!("London")),
            ])),
            secrets: Some(BTreeMap::from([
                (
                    "card_number".to_owned(),
                    "4242 4242 4242 4242".to_owned().into(),
                ),
                ("cvv".to_owned(), "123".to_owned().into()),
            ])),
            bots: Some(neha::vault::VaultBots::Chosen(vec![bot])),
        },
    )
    .await
    .unwrap();
    let entry = answered_entry(&saved);

    let request = structured_vault_request(
        &space,
        owner.clone(),
        bot,
        chat,
        run,
        "travel-card",
        neha::vault::VaultTemplate::Card,
        Some(BTreeMap::from([
            ("billing_postal".to_owned(), json!("SW1A 1AA")),
            ("billing_country".to_owned(), json!("GB")),
        ])),
        Some(entry),
    )
    .await;

    // Attempting to clear a Space-derived card field (`brand: null`) is rejected.
    let spoofed = refused(
        super::super::vault_submit(
            &context,
            &owner,
            Id::new(),
            "replace-card-null-brand".to_owned(),
            request,
            None,
            Some(BTreeMap::from([
                (
                    "card_number".to_owned(),
                    "5555 5555 5555 4444".to_owned().into(),
                ),
                ("cvv".to_owned(), "456".to_owned().into()),
            ])),
            Some(BTreeMap::from([
                ("brand".to_owned(), json!(null)),
                ("exp_month".to_owned(), json!(11)),
                ("exp_year".to_owned(), json!(2030)),
            ])),
            None,
            false,
        )
        .await,
    );
    assert_eq!(spoofed.code(), ErrorCode::InvalidArgument);

    // Replacing Visa with Mastercard re-derives brand and last4 while clearing
    // both an existing optional field and a defaulted optional field.
    super::super::vault_submit(
        &context,
        &owner,
        Id::new(),
        "replace-card-valid".to_owned(),
        request,
        None,
        Some(BTreeMap::from([
            (
                "card_number".to_owned(),
                "5555 5555 5555 4444".to_owned().into(),
            ),
            ("cvv".to_owned(), "456".to_owned().into()),
        ])),
        Some(BTreeMap::from([
            ("exp_month".to_owned(), json!(11)),
            ("exp_year".to_owned(), json!(2030)),
            ("cardholder_name".to_owned(), json!(null)),
            ("billing_postal".to_owned(), json!(null)),
        ])),
        None,
        false,
    )
    .await
    .unwrap();

    let state = space.plane.state.read().unwrap();
    let view = state.vault_entry(entry).expect("replaced card entry");
    let values = view.values.as_ref().expect("card public values");
    assert_eq!(values.get("brand"), Some(&json!("Mastercard")));
    assert_eq!(values.get("last4"), Some(&json!("4444")));
    assert_eq!(values.get("exp_month"), Some(&json!(11)));
    assert_eq!(values.get("exp_year"), Some(&json!(2030)));
    assert_eq!(values.get("billing_city"), Some(&json!("London")));
    assert_eq!(values.get("billing_country"), Some(&json!("GB")));
    assert!(!values.contains_key("cardholder_name"));
    assert!(!values.contains_key("billing_postal"));
}
