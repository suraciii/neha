//! Backend-neutral storage contracts.
//!
//! Each backend supplies one fixture. The test bodies below use only the public
//! store handles and domain types, so a second backend reuses every case.

use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha::time::Timestamp;
use serde_json::json;
use tempfile::TempDir;

use crate::home::Home;
use crate::hosting::{HostError, HostStore, SpaceLeave};
use crate::identity::{
    Account, AuthenticatorChange, AuthenticatorStarted, Identity, InvitationCreated,
    InvitationRevoked, Login, PAIRING_TTL_SECS, PairingState, SessionClient,
};
use crate::secrets::{Secrets, SecretsError};
use crate::store::{
    AppendRequest, ReasoningRow, ReasoningWrite, RunMetadataWrite, Store, StoreError,
    StoredPushSubscription, VaultValueWrite,
};

#[cfg(feature = "postgres")]
mod postgres_fixture;
mod sqlite_fixture;

pub(super) struct ContractStores {
    _directory: TempDir,
    pub(super) home: Home,
    pub(super) store: Arc<Store>,
    pub(super) identity: Arc<Identity>,
    pub(super) host: Arc<HostStore>,
}

#[cfg(feature = "postgres")]
static PG_CONTRACT_LOCK: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(())));

pub(super) trait ContractFixture {
    async fn open() -> ContractStores;

    /// Returns why this backend cannot run in the current environment.
    fn skip_reason() -> Option<&'static str> {
        None
    }
}

fn event() -> EventDraft {
    let user = Id::new();
    EventDraft::new(
        EventKind::UserJoined,
        Author::User(user),
        json!({"display_name": "Ada", "is_admin": true}),
    )
}

fn reasoning_row(text: Option<&str>) -> ReasoningRow {
    let text = text.map(str::to_owned);
    ReasoningRow {
        text_bytes: text.as_ref().map_or(0, |text| text.len() as u64),
        text,
        preview: "A preview".to_owned(),
        omitted_bytes: 0,
        redacted: false,
    }
}

fn run_started(run: Id, user: Id) -> EventDraft {
    EventDraft::new(
        EventKind::RunStarted,
        Author::Bot(Id::new()),
        json!({
            "run": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
        }),
    )
    .acting(user)
}

fn run_finished(run: Id, user: Id) -> EventDraft {
    EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(Id::new()),
        json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
    )
    .acting(user)
}

async fn owner(identity: &Identity) -> (Account, String, Id) {
    let (account, token) = identity
        .create_owner("Owner", "correct horse battery staple")
        .await
        .unwrap();
    let session = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session
        .id;
    (account, token, session)
}

async fn command_idempotency_and_fingerprint_conflicts<F: ContractFixture>() {
    let fixture = F::open().await;
    let command = Id::new();
    let first = fixture
        .store
        .append(
            AppendRequest::new(command, "command:v1", vec![event()])
                .with_result(json!({"ok": true})),
        )
        .await
        .unwrap();
    assert!(!first.existing);
    let before = fixture.store.last_seq().await.unwrap();

    let repeated = fixture
        .store
        .append(
            AppendRequest::new(command, "command:v1", vec![event()])
                .with_result(json!({"ok": true})),
        )
        .await
        .unwrap();
    assert!(repeated.existing);
    assert_eq!(repeated.events, first.events);
    assert_eq!(repeated.result, first.result);
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);

    let conflict = fixture
        .store
        .append(AppendRequest::new(command, "command:v2", vec![event()]))
        .await
        .unwrap_err();
    assert!(matches!(conflict, StoreError::IdempotencyConflict(id) if id == command));
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
}

async fn claimed_commands_settle_once<F: ContractFixture>() {
    let fixture = F::open().await;
    let command = Id::new();
    assert!(
        fixture
            .store
            .claim_command(command, "effect:v1")
            .await
            .unwrap()
            .is_none()
    );
    let pending = fixture
        .store
        .claim_command(command, "effect:v1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.fingerprint, "effect:v1");
    assert!(pending.result.is_none());
    assert!(matches!(
        fixture.store.claim_command(command, "effect:v2").await,
        Err(StoreError::IdempotencyConflict(id)) if id == command
    ));

    fixture
        .store
        .settle_command(command, json!({"done": true}))
        .await
        .unwrap();
    fixture
        .store
        .settle_command(command, json!({"done": true}))
        .await
        .unwrap();
    let settled = fixture.store.command(command).await.unwrap().unwrap();
    assert_eq!(settled.result, Some(json!({"done": true})));
}

async fn sequence_allocation_is_monotonic_and_unique<F: ContractFixture>() {
    let fixture = F::open().await;
    let mut tasks = Vec::new();
    for index in 0..16 {
        let store = fixture.store.clone();
        tasks.push(tokio::spawn(async move {
            store
                .append(AppendRequest::new(
                    Id::new(),
                    format!("sequence:{index}"),
                    vec![event()],
                ))
                .await
                .unwrap()
                .events[0]
                .seq
        }));
    }
    let mut sequences = Vec::new();
    for task in tasks {
        sequences.push(task.await.unwrap().as_i64());
    }
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=16).collect::<Vec<_>>());
    assert_eq!(
        fixture.store.last_seq().await.unwrap(),
        Seq::from_i64(16).unwrap()
    );
}

async fn vault_and_event_changes_roll_back_together<F: ContractFixture>() {
    let fixture = F::open().await;
    let entry = Id::new();
    let owner = Id::new();
    let sealed = Id::new();
    let command = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(command, "vault:first", vec![event()]).with_vault_writes(vec![
                VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext: vec![1, 2, 3],
                },
            ]),
        )
        .await
        .unwrap();
    let before = fixture.store.last_seq().await.unwrap();
    let replacement = Id::new();

    fixture
        .store
        .refuse_next_append_before_commit_for_test("vault:rollback");
    let refused = fixture
        .store
        .append(
            AppendRequest::new(replacement, "vault:rollback", vec![event()]).with_vault_writes(
                vec![VaultValueWrite::Upsert {
                    entry,
                    owner: Id::new(),
                    sealed: Id::new(),
                    ciphertext: vec![4, 5, 6],
                }],
            ),
        )
        .await;
    assert!(refused.is_err());

    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
    assert!(fixture.store.command(replacement).await.unwrap().is_none());
    let values = fixture.store.vault_values_for(&[entry]).await.unwrap();
    let stored = values.get(&entry).unwrap();
    assert_eq!(stored.owner, owner);
    assert_eq!(stored.sealed, sealed);
    assert_eq!(stored.ciphertext, vec![1, 2, 3]);
    let page = fixture.store.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 1);
}

async fn reasoning_and_metadata_commit_with_the_reply<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = reasoning_row(Some("Consider the evidence."));
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:first", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row.clone()),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "model-one".to_owned(),
                    thinking_level: Some(ThinkingLevel::High),
                }),
        )
        .await
        .unwrap();

    let stored = fixture.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.run, run);
    assert_eq!(stored.step, 1);
    assert_eq!(stored.row, row);
    let summaries = fixture
        .store
        .reasoning_summaries(run, &[1, 2])
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    let summary = &summaries[&1];
    assert!(summary.provided);
    assert!(!summary.redacted);
    assert_eq!(summary.preview, "A preview");
    assert_eq!(summary.text_bytes, row.text_bytes);
    assert_eq!(summary.omitted_bytes, 0);
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    let metadata = &metadata[&run];
    assert_eq!(metadata.model_name, "model-one");
    assert_eq!(metadata.thinking_level, Some(ThinkingLevel::High));
    assert!(metadata.has_reasoning);

    let replacement = ReasoningRow {
        text: None,
        preview: "Hidden".to_owned(),
        text_bytes: 0,
        omitted_bytes: 0,
        redacted: true,
    };
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:replace", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(replacement.clone()),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "model-two".to_owned(),
                    thinking_level: None,
                }),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.store.reasoning(run, 1).await.unwrap().unwrap().row,
        replacement
    );
    let summaries = fixture.store.reasoning_summaries(run, &[1]).await.unwrap();
    assert!(!summaries[&1].provided);
    assert!(summaries[&1].redacted);
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "model-two");
    assert_eq!(metadata[&run].thinking_level, None);
    assert!(metadata[&run].has_reasoning);

    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:delete", vec![event()]).with_reasoning(
                ReasoningWrite {
                    run,
                    step: 1,
                    row: None,
                },
            ),
        )
        .await
        .unwrap();
    assert!(fixture.store.reasoning(run, 1).await.unwrap().is_none());
    assert!(
        fixture
            .store
            .reasoning_summaries(run, &[1])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!fixture.store.run_metadata(&[run]).await.unwrap()[&run].has_reasoning);
    let missing = Id::new();
    assert!(fixture.store.reasoning(missing, 1).await.unwrap().is_none());
    assert!(
        fixture
            .store
            .reasoning_summaries(run, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(fixture.store.run_metadata(&[]).await.unwrap().is_empty());
}

async fn reasoning_rows_normalize_nul_for_postgres_text<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = crate::commands::reasoning_row(neha_loop::model::ReasoningCapture {
        text: Some("before\0after".to_owned()),
        redacted: false,
    });
    assert_eq!(row.text.as_deref(), Some("before after"));
    assert_eq!(row.preview, "before after");
    assert_eq!(row.text_bytes, 12);
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:nul", vec![event()]).with_reasoning(
                ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row),
                },
            ),
        )
        .await
        .unwrap();

    let stored = fixture.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.row.text.as_deref(), Some("before after"));
    assert_eq!(stored.row.preview, "before after");
    assert_eq!(stored.row.text_bytes, 12);
}

async fn oversized_reasoning_rows_are_not_returned<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = ReasoningRow {
        // A corrupt or hostile row: the stored body is over the limit while its
        // declared byte count is tiny. Reads must bound the body in SQL, not
        // materialize it and notice afterwards.
        text: Some("x".repeat(70 * 1024)),
        preview: "p".repeat(200),
        text_bytes: 1,
        omitted_bytes: 0,
        redacted: false,
    };
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:oversized", vec![event()]).with_reasoning(
                ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row),
                },
            ),
        )
        .await
        .unwrap();

    let stored = fixture.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.row.text, None, "the oversized body is not returned");
    assert_eq!(stored.row.preview, "");
    let summaries = fixture.store.reasoning_summaries(run, &[1]).await.unwrap();
    let summary = &summaries[&1];
    assert!(!summary.provided);
    assert_eq!(summary.preview, "");
}

async fn reasoning_and_metadata_roll_back_with_the_append<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = reasoning_row(Some("Original reasoning."));
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:original", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row.clone()),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "original-model".to_owned(),
                    thinking_level: Some(ThinkingLevel::Low),
                }),
        )
        .await
        .unwrap();
    let before = fixture.store.last_seq().await.unwrap();
    let command = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("reasoning:rollback");
    let refused = fixture
        .store
        .append(
            AppendRequest::new(command, "reasoning:rollback", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(reasoning_row(Some("Replacement reasoning."))),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "replacement-model".to_owned(),
                    thinking_level: Some(ThinkingLevel::Max),
                }),
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
    assert!(fixture.store.command(command).await.unwrap().is_none());
    let events = fixture.store.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(events.events.len(), 1);
    assert_eq!(
        fixture.store.reasoning(run, 1).await.unwrap().unwrap().row,
        row
    );
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "original-model");
    assert_eq!(metadata[&run].thinking_level, Some(ThinkingLevel::Low));
}

async fn reasoning_and_metadata_survive_finish_and_rebuild<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let run = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:started", vec![run_started(run, user)])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(reasoning_row(Some("Durable reasoning."))),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "durable-model".to_owned(),
                    thinking_level: Some(ThinkingLevel::Medium),
                }),
        )
        .await
        .unwrap();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "reasoning:finished",
            vec![run_finished(run, user)],
        ))
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .reasoning(run, 1)
            .await
            .unwrap()
            .unwrap()
            .row
            .text
            .as_deref(),
        Some("Durable reasoning.")
    );

    fixture.store.rebuild_projections().await.unwrap();

    assert_eq!(
        fixture
            .store
            .reasoning(run, 1)
            .await
            .unwrap()
            .unwrap()
            .row
            .text
            .as_deref(),
        Some("Durable reasoning.")
    );
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "durable-model");
    assert_eq!(metadata[&run].thinking_level, Some(ThinkingLevel::Medium));
    assert!(metadata[&run].has_reasoning);
}

async fn auxiliary_secrets_bind_space_and_row_names<F: ContractFixture>() {
    let fixture = F::open().await;
    let key = [42_u8; 32];
    let secrets = Secrets::with_key_for_test(
        &fixture.home,
        fixture.store.clone(),
        fixture.store.space_scope().to_owned(),
        key,
    )
    .unwrap();
    let first = Id::new();
    let second = Id::new();
    secrets
        .store_provider_key(first, "first-key")
        .await
        .unwrap();
    assert_eq!(secrets.provider_key(first).await.unwrap(), "first-key");
    let sealed = fixture
        .store
        .secret(&format!("provider:{first}"))
        .await
        .unwrap()
        .unwrap();

    fixture
        .store
        .put_secret(format!("provider:{second}"), sealed.clone())
        .await
        .unwrap();
    assert!(matches!(
        secrets.provider_key(second).await,
        Err(SecretsError::Decrypt)
    ));

    let other = F::open().await;
    assert_ne!(fixture.store.space_scope(), other.store.space_scope());
    let other_secrets = Secrets::with_key_for_test(
        &other.home,
        other.store.clone(),
        other.store.space_scope().to_owned(),
        key,
    )
    .unwrap();
    let same_row = Id::new();
    let same_name = format!("provider:{same_row}");
    secrets
        .store_provider_key(same_row, "same-key")
        .await
        .unwrap();
    let same_sealed = fixture.store.secret(&same_name).await.unwrap().unwrap();
    other
        .store
        .put_secret(same_name, same_sealed)
        .await
        .unwrap();
    assert!(matches!(
        other_secrets.provider_key(same_row).await,
        Err(SecretsError::Decrypt)
    ));
}

async fn master_key_first_write_converges<F: ContractFixture>() {
    let fixture = F::open().await;
    let scope = fixture.store.space_scope().to_owned();
    let (first, second) = tokio::join!(
        fixture
            .store
            .get_or_create_master_key(scope.clone(), vec![1, 2, 3]),
        fixture.store.get_or_create_master_key(scope, vec![4, 5, 6]),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first, second);
    assert!(first == vec![1, 2, 3] || first == vec![4, 5, 6]);
    assert_eq!(fixture.store.master_key().await.unwrap(), Some(first));
}

async fn push_subscription_replacement_is_atomic<F: ContractFixture>() {
    let fixture = F::open().await;
    let account = Id::new();
    let session = Id::new();
    let first = StoredPushSubscription {
        endpoint: "https://push.example/one".to_owned(),
        account_id: account.to_string(),
        session_id: Some(session.to_string()),
        p256dh: "key-one".to_owned(),
        auth: "auth-one".to_owned(),
        created_at: 10,
    };
    let mut second = StoredPushSubscription {
        endpoint: "https://push.example/two".to_owned(),
        account_id: account.to_string(),
        session_id: Some(session.to_string()),
        p256dh: "key-two".to_owned(),
        auth: "auth-two".to_owned(),
        created_at: 20,
    };
    fixture
        .store
        .save_push_subscriptions(vec![first.clone(), second.clone()])
        .await
        .unwrap();
    let stored = fixture.store.push_subscriptions().await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].endpoint, first.endpoint);
    assert_eq!(stored[1].endpoint, second.endpoint);

    fixture.store.fail_next_push_subscription_save_for_test();
    let mut failed = second.clone();
    failed.p256dh = "failed-rotation".to_owned();
    assert!(
        fixture
            .store
            .save_push_subscriptions(vec![failed])
            .await
            .is_err()
    );
    let stored = fixture.store.push_subscriptions().await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].endpoint, first.endpoint);
    assert_eq!(stored[1].endpoint, second.endpoint);
    assert_eq!(stored[1].p256dh, "key-two");

    second.p256dh = "rotated".to_owned();
    second.created_at = 99;
    fixture
        .store
        .save_push_subscriptions(vec![second.clone()])
        .await
        .unwrap();
    let stored = fixture.store.push_subscriptions().await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].endpoint, second.endpoint);
    assert_eq!(stored[0].p256dh, "rotated");
    assert_eq!(stored[0].created_at, 20);
}

async fn sessions_authenticate_and_revoke_idempotently<F: ContractFixture>() {
    let fixture = F::open().await;
    let (account, token, caller) = owner(&fixture.identity).await;
    assert_eq!(
        fixture
            .identity
            .authenticate(&token)
            .await
            .unwrap()
            .unwrap()
            .id,
        account.id
    );
    let (second_token, second) = fixture
        .identity
        .issue_session(account.id, SessionClient::new("cli", "second"))
        .await
        .unwrap();
    assert!(
        fixture
            .identity
            .session_exists(account.id, second.id)
            .await
            .unwrap()
    );

    let command = Id::new();
    let answer = fixture
        .identity
        .revoke_session_for_command(command, "session:revoke", account.id, caller, second.id)
        .await
        .unwrap();
    assert!(
        !fixture
            .identity
            .session_exists(account.id, second.id)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .identity
            .authenticate(&second_token)
            .await
            .unwrap()
            .is_none()
    );
    let repeated = fixture
        .identity
        .revoke_session_for_command(command, "session:revoke", account.id, caller, second.id)
        .await
        .unwrap();
    assert_eq!(answer, repeated);
}

async fn passkeys_follow_their_sessions<F: ContractFixture>() {
    let fixture = F::open().await;
    let (account, _token, session) = owner(&fixture.identity).await;
    let credential = vec![1_u8, 2, 3, 4];
    fixture
        .identity
        .add_passkey(
            account.id,
            session,
            &credential,
            "stored-state",
            Some("Phone"),
        )
        .await
        .unwrap();
    let views = fixture
        .identity
        .passkey_views(account.id, session)
        .await
        .unwrap();
    assert_eq!(views.len(), 1);
    assert!(!views[0].current_session);
    assert_eq!(views[0].session_count, 0);

    let mut observed = None;
    let callback_marker = "non-static callback".to_owned();
    let token = fixture
        .identity
        .finish_passkey_sign_in(
            account.id,
            &credential,
            SessionClient::new("browser", "Web"),
            |stored| {
                observed = Some((stored.to_owned(), callback_marker.clone()));
                Ok(None)
            },
        )
        .await
        .unwrap();
    assert_eq!(
        observed.unwrap(),
        ("stored-state".to_owned(), "non-static callback".to_owned())
    );
    let signed_in = fixture
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;
    let views = fixture
        .identity
        .passkey_views(account.id, signed_in.id)
        .await
        .unwrap();
    assert!(views[0].current_session);
    assert_eq!(views[0].session_count, 1);
    assert!(
        fixture
            .identity
            .rename_passkey(account.id, session, &credential, Some("Work key"))
            .await
            .unwrap()
    );
    let ended = fixture
        .identity
        .remove_passkey(account.id, &credential)
        .await
        .unwrap()
        .unwrap();
    assert!(ended.contains(&signed_in.id));
    assert!(
        fixture
            .identity
            .authenticate(&token)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .identity
            .passkeys(account.id)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn authenticator_codes_complete_once<F: ContractFixture>() {
    let fixture = F::open().await;
    let (account, _token, _session) = owner(&fixture.identity).await;
    let sealed = vec![9_u8, 8, 7];
    let started = fixture
        .identity
        .set_authenticator_for_command(Id::new(), "authenticator:start", account.id, &sealed)
        .await
        .unwrap();
    assert!(matches!(started, AuthenticatorStarted::Made));
    let confirmed = fixture
        .identity
        .confirm_authenticator_for_command(
            Id::new(),
            "authenticator:confirm",
            account.id,
            &sealed,
            5,
        )
        .await
        .unwrap();
    assert!(matches!(confirmed, AuthenticatorChange::Changed { .. }));
    assert!(
        fixture
            .identity
            .confirmed_authenticators()
            .await
            .unwrap()
            .contains(&account.id)
    );

    let Login::CodeRequired {
        password_hash,
        sealed,
        ..
    } = fixture
        .identity
        .login_with(
            "Owner",
            "correct horse battery staple",
            SessionClient::new("browser", "Web"),
        )
        .await
        .unwrap()
    else {
        panic!("a confirmed Authenticator must require a code");
    };
    let token = fixture
        .identity
        .finish_sign_in(
            account.id,
            SessionClient::new("browser", "Web"),
            &password_hash,
            &sealed,
            6,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .identity
            .authenticate(&token)
            .await
            .unwrap()
            .unwrap()
            .id,
        account.id
    );
    assert!(matches!(
        fixture
            .identity
            .finish_sign_in(
                account.id,
                SessionClient::new("browser", "Web"),
                &password_hash,
                &sealed,
                6
            )
            .await,
        Err(crate::identity::IdentityError::CodeUsed)
    ));
}

async fn invitations_claim_once_and_replay_commands<F: ContractFixture>() {
    let fixture = F::open().await;
    let (account, _token, _session) = owner(&fixture.identity).await;
    let command = Id::new();
    let InvitationCreated::Made {
        invitation,
        secret,
        answer,
        notice,
    } = fixture
        .identity
        .create_invitation_for_command(command, "invitation:create", account.id, true, "Label")
        .await
        .unwrap()
    else {
        panic!("a new invitation command must create one invitation");
    };
    assert_eq!(invitation.label, "Label");
    let InvitationCreated::Recorded {
        answer: repeated,
        notice: repeated_notice,
    } = fixture
        .identity
        .create_invitation_for_command(command, "invitation:create", account.id, true, "Label")
        .await
        .unwrap()
    else {
        panic!("a repeated invitation command must answer from the record");
    };
    assert_eq!(answer, repeated);
    assert_eq!(repeated_notice, Some(notice));
    assert!(
        fixture
            .identity
            .pending_notices()
            .await
            .unwrap()
            .contains(&(command, notice, account.id))
    );

    let joined = Id::new();
    assert!(
        fixture
            .identity
            .reserve_invitation(&secret, joined)
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .identity
            .reserve_invitation(&secret, joined)
            .await
            .unwrap()
    );
    fixture.identity.release_invitation(joined).await.unwrap();
    assert!(
        fixture
            .identity
            .reserve_invitation(&secret, joined)
            .await
            .unwrap()
    );
    fixture.identity.finalize_invitation(joined).await.unwrap();
    assert!(fixture.identity.invitations().await.unwrap().is_empty());

    let (revoked, _secret) = fixture
        .identity
        .create_invitation(Id::new(), account.id)
        .await
        .unwrap();
    let revoke_command = Id::new();
    let InvitationRevoked::Revoked { answer, .. } = fixture
        .identity
        .revoke_invitation_for_command(
            revoke_command,
            "invitation:revoke",
            account.id,
            revoked.id,
            true,
        )
        .await
        .unwrap()
    else {
        panic!("a pending invitation must revoke");
    };
    let InvitationRevoked::Recorded {
        answer: repeated, ..
    } = fixture
        .identity
        .revoke_invitation_for_command(
            revoke_command,
            "invitation:revoke",
            account.id,
            revoked.id,
            true,
        )
        .await
        .unwrap()
    else {
        panic!("a repeated revoke must answer from the record");
    };
    assert_eq!(answer, repeated);
    fixture.identity.clear_notice(command).await.unwrap();
    fixture.identity.clear_notice(revoke_command).await.unwrap();
    assert!(fixture.identity.pending_notices().await.unwrap().is_empty());
}

async fn pairing_publishes_only_a_final_token<F: ContractFixture>() {
    let fixture = F::open().await;
    let (account, _token, _session) = owner(&fixture.identity).await;
    let started = fixture
        .identity
        .begin_pairing_from(
            "test-source",
            "Machine",
            "/workspace",
            "machine-token",
            "poll-secret",
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .identity
            .pairing(&started.device, "poll-secret")
            .await
            .unwrap(),
        Some(PairingState::Pending)
    );
    let request = fixture
        .identity
        .pairing_request(&started.code)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.device, started.device);
    let computer = Id::new();
    assert!(
        fixture
            .identity
            .reserve_pairing(&started.code, account.id, computer)
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .identity
            .reserve_pairing(&started.code, account.id, computer)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .identity
            .pairing(&started.device, "poll-secret")
            .await
            .unwrap(),
        Some(PairingState::Pending)
    );
    assert!(
        fixture
            .identity
            .finalize_pairing(account.id, computer)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .identity
            .pairing(&started.device, "poll-secret")
            .await
            .unwrap(),
        Some(PairingState::Approved { computer })
    );
    assert_eq!(
        fixture
            .identity
            .authenticate_computer("machine-token")
            .await
            .unwrap(),
        Some(computer)
    );

    let released = fixture
        .identity
        .begin_pairing_from(
            "test-source",
            "Second",
            "/workspace",
            "second-token",
            "second-poll",
        )
        .await
        .unwrap();
    fixture
        .identity
        .pairing_request(&released.code)
        .await
        .unwrap();
    let second_computer = Id::new();
    assert!(
        fixture
            .identity
            .reserve_pairing(&released.code, account.id, second_computer)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .identity
            .release_pairing(account.id, second_computer)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .identity
            .reserve_pairing(&released.code, account.id, second_computer)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .identity
            .finalize_pairing(account.id, second_computer)
            .await
            .unwrap()
    );

    let expired = fixture
        .identity
        .begin_pairing_at(
            0,
            "test-source",
            "Expired",
            "/workspace",
            "expired-token",
            "expired-poll",
        )
        .await
        .unwrap();
    assert!(
        fixture
            .identity
            .pairing_at(
                PAIRING_TTL_SECS * 1_000_000,
                &expired.device,
                "expired-poll"
            )
            .await
            .unwrap()
            .is_none()
    );
}

async fn hosting_enforces_accounts_memberships_quota_and_retention<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = fixture
        .host
        .create_account("owner@example.com", "Owner", "hash", true, 1)
        .await
        .unwrap();
    let member = fixture
        .host
        .create_account("member@example.com", "Member", "hash", false, 2)
        .await
        .unwrap();
    let local = fixture
        .host
        .create_local_account("LocalUser", "Local User", "hash", false, 1)
        .await
        .unwrap();
    assert_eq!(local.email, None);
    assert_eq!(local.username.as_deref(), Some("localuser"));
    assert_eq!(
        fixture
            .host
            .account_by_username("LOCALUSER")
            .await
            .unwrap()
            .unwrap()
            .0
            .id,
        local.id
    );
    assert!(matches!(
        fixture
            .host
            .create_local_account("localuser", "Duplicate", "hash", false, 1)
            .await,
        Err(HostError::UsernameTaken)
    ));
    let local_session = fixture
        .host
        .create_session(local.id, "cli", "Workstation", &[6; 32])
        .await
        .unwrap();
    let local_sessions = fixture.host.sessions_for(local.id).await.unwrap();
    assert_eq!(local_sessions.len(), 1);
    assert_eq!(local_sessions[0].id, local_session.id);
    assert_eq!(local_sessions[0].kind, "cli");
    assert_eq!(local_sessions[0].name, "Workstation");
    assert_eq!(
        fixture
            .host
            .account_password_hash(local.id)
            .await
            .unwrap()
            .as_deref(),
        Some("hash")
    );
    let other_session = fixture
        .host
        .create_session(local.id, "browser", "Other", &[8; 32])
        .await
        .unwrap();
    assert!(
        fixture
            .host
            .set_password_and_revoke(local.id, local_session.id, "wrong", "new-hash")
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.host.session_active(other_session.id).await.unwrap());
    let credential_owner = fixture
        .host
        .create_local_account("credential-owner", "Credential Owner", "hash", true, 2)
        .await
        .unwrap();
    let mut credential_spaces = Vec::new();
    for index in 0..2 {
        let space = fixture
            .host
            .reserve_space(
                Id::new(),
                &format!("credential-{index}"),
                &format!("Credential {index}"),
                credential_owner.id,
                2,
                None,
            )
            .await
            .unwrap();
        fixture.host.activate_space(space.id).await.unwrap();
        fixture
            .host
            .ensure_space_member(space.id, local.id, "member")
            .await
            .unwrap();
        let session = if index == 0 {
            local_session.id
        } else {
            other_session.id
        };
        fixture
            .host
            .issue_space_session(space.id, local.id, session)
            .await
            .unwrap();
        credential_spaces.push(space.id);
    }
    let revoked = fixture
        .host
        .set_password_and_revoke(local.id, local_session.id, "hash", "new-hash")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked.sessions, [other_session.id]);
    assert_eq!(
        revoked.credentials,
        [(credential_spaces[1], other_session.id)]
    );
    assert!(fixture.host.session_active(local_session.id).await.unwrap());
    assert!(!fixture.host.session_active(other_session.id).await.unwrap());
    assert_eq!(
        fixture
            .host
            .account_password_hash(local.id)
            .await
            .unwrap()
            .as_deref(),
        Some("new-hash")
    );
    let revoked_caller = fixture
        .host
        .create_local_account("revoked-caller", "Revoked", "old-hash", false, 1)
        .await
        .unwrap();
    let revoked_session = fixture
        .host
        .create_session(revoked_caller.id, "browser", "Caller", &[9; 32])
        .await
        .unwrap();
    let surviving_session = fixture
        .host
        .create_session(revoked_caller.id, "browser", "Other", &[10; 32])
        .await
        .unwrap();
    fixture
        .host
        .revoke_session(revoked_session.id)
        .await
        .unwrap();
    assert!(matches!(
        fixture
            .host
            .set_password_and_revoke(
                revoked_caller.id,
                revoked_session.id,
                "old-hash",
                "new-hash",
            )
            .await,
        Err(HostError::Invalid(_))
    ));
    assert_eq!(
        fixture
            .host
            .account_password_hash(revoked_caller.id)
            .await
            .unwrap()
            .as_deref(),
        Some("old-hash")
    );
    assert!(
        fixture
            .host
            .session_active(surviving_session.id)
            .await
            .unwrap()
    );

    let disabled = fixture
        .host
        .create_local_account("disabled-caller", "Disabled", "old-hash", false, 1)
        .await
        .unwrap();
    let disabled_session = fixture
        .host
        .create_session(disabled.id, "browser", "Caller", &[11; 32])
        .await
        .unwrap();
    fixture
        .host
        .set_account_status(disabled.id, "disabled")
        .await
        .unwrap();
    assert!(matches!(
        fixture
            .host
            .set_password_and_revoke(disabled.id, disabled_session.id, "old-hash", "new-hash")
            .await,
        Err(HostError::Invalid(_))
    ));
    assert_eq!(
        fixture
            .host
            .account_password_hash(disabled.id)
            .await
            .unwrap()
            .as_deref(),
        Some("old-hash")
    );
    assert_eq!(
        fixture.host.sessions_for(disabled.id).await.unwrap().len(),
        1
    );
    let (invitation_token, invitation) = fixture
        .host
        .create_account_invitation(owner.id, 3, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(invitation.quota, 3);
    let invited = fixture
        .host
        .redeem_account_invitation(
            &invitation_token,
            "invited@example.com",
            "Invited",
            "hash",
            &[7_u8; 32],
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(invited.space_quota, 3);

    let space = fixture
        .host
        .reserve_space(Id::new(), "quota", "Quota", owner.id, 1, None)
        .await
        .unwrap();
    fixture.host.activate_space(space.id).await.unwrap();
    assert!(matches!(
        fixture
            .host
            .reserve_space(Id::new(), "over-quota", "Over", owner.id, 1, None)
            .await,
        Err(HostError::Quota)
    ));
    assert_eq!(fixture.host.active_owned(owner.id).await.unwrap(), 1);

    let (space_token, _invitation) = fixture
        .host
        .create_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(60),
            Some("For Member"),
        )
        .await
        .unwrap();
    assert_eq!(_invitation.label.as_deref(), Some("For Member"));
    let (_accepted, joined) = fixture
        .host
        .accept_space_invitation(&space_token, member.id)
        .await
        .unwrap();
    assert!(joined);
    assert_eq!(
        fixture
            .host
            .space_role(space.id, member.id)
            .await
            .unwrap()
            .as_deref(),
        Some("member")
    );
    assert!(
        fixture
            .host
            .space_member_active(space.id, member.id)
            .await
            .unwrap()
    );

    let leave = fixture.host.leave_space(space.id, member.id).await.unwrap();
    assert!(!leave.cleaned);
    assert!(
        !fixture
            .host
            .space_member_active(space.id, member.id)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .host
            .pending_space_member_cleanups(space.id)
            .await
            .unwrap(),
        vec![(member.id, leave.generation)]
    );
    fixture
        .host
        .complete_space_member_cleanup(space.id, member.id)
        .await
        .unwrap();
    let repeated: SpaceLeave = fixture.host.leave_space(space.id, member.id).await.unwrap();
    assert!(repeated.cleaned);
    assert!(
        fixture
            .host
            .pending_space_member_cleanups(space.id)
            .await
            .unwrap()
            .is_empty()
    );

    let now = Timestamp::now().as_microseconds();
    let deleted = fixture
        .host
        .delete_space(space.id, owner.id, "Quota", now)
        .await
        .unwrap();
    assert_eq!(deleted.status, "deleted");
    let restored = fixture.host.restore_deleted_space(space.id).await.unwrap();
    assert_eq!(restored.status, "active");
    assert_eq!(fixture.host.active_owned(owner.id).await.unwrap(), 1);

    let retention = i64::try_from(crate::hosting::SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
    let deleted_at = Timestamp::now().as_microseconds() - retention - 1;
    fixture
        .host
        .delete_space(space.id, owner.id, "Quota", deleted_at)
        .await
        .unwrap();
    assert!(matches!(
        fixture.host.restore_deleted_space(space.id).await,
        Err(HostError::SpaceNotFound)
    ));
    assert!(
        fixture
            .host
            .purge_deleted_spaces(deleted_at - 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .host
            .purge_deleted_spaces(deleted_at + 1)
            .await
            .unwrap(),
        vec![(space.id, "quota".to_owned())]
    );
    fixture.host.delete_space_row(space.id).await.unwrap();
    assert!(fixture.host.space(space.id).await.unwrap().is_none());
    assert!(fixture.host.sealed_address("quota").await.unwrap());

    let revoked = fixture.host.disable_account(invited.id).await.unwrap();
    assert_eq!(revoked.len(), 1);
    assert!(!fixture.host.session_active(revoked[0]).await.unwrap());
    assert_eq!(
        fixture
            .host
            .account(invited.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "disabled"
    );

    let transfer = fixture
        .host
        .reserve_space(
            Id::new(),
            "operator-transfer",
            "Transfer",
            owner.id,
            1,
            None,
        )
        .await
        .unwrap();
    fixture.host.activate_space(transfer.id).await.unwrap();
    fixture
        .host
        .ensure_space_member(transfer.id, member.id, "member")
        .await
        .unwrap();
    fixture
        .host
        .apply_space_directory(
            transfer.id,
            member.id,
            &[(owner.id, "admin"), (member.id, "owner")],
            Some(member.id),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .host
            .space(transfer.id)
            .await
            .unwrap()
            .unwrap()
            .owner_account_id,
        member.id
    );
    assert!(
        !fixture
            .host
            .account(owner.id)
            .await
            .unwrap()
            .unwrap()
            .is_operator
    );
    assert!(
        fixture
            .host
            .account(member.id)
            .await
            .unwrap()
            .unwrap()
            .is_operator
    );
    let requested = Id::from_deterministic(0, &[b"contract-request".as_slice()]);
    let (first_token, first) = fixture
        .host
        .create_space_invitation_idempotent(
            member.id,
            transfer.id,
            Duration::from_secs(60),
            Some("retry"),
            Some(requested),
            &[9; 32],
        )
        .await
        .unwrap();
    let (second_token, second) = fixture
        .host
        .create_space_invitation_idempotent(
            member.id,
            transfer.id,
            Duration::from_secs(60),
            Some("retry"),
            Some(requested),
            &[9; 32],
        )
        .await
        .unwrap();
    assert!(first_token.is_some());
    assert_eq!(second_token, None);
    assert_eq!(first.id, requested);
    assert_eq!(first.id, second.id);
}

macro_rules! contract_tests {
    ($module:ident, $fixture:ty) => {
        mod $module {
            use super::*;

            fn skip_reason() -> Option<&'static str> {
                <$fixture as ContractFixture>::skip_reason()
            }

            #[tokio::test]
            async fn command_idempotency_and_fingerprint_conflicts() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::command_idempotency_and_fingerprint_conflicts::<$fixture>().await;
            }

            #[tokio::test]
            async fn claimed_commands_settle_once() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::claimed_commands_settle_once::<$fixture>().await;
            }

            #[tokio::test]
            async fn sequence_allocation_is_monotonic_and_unique() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::sequence_allocation_is_monotonic_and_unique::<$fixture>().await;
            }

            #[tokio::test]
            async fn vault_and_event_changes_roll_back_together() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::vault_and_event_changes_roll_back_together::<$fixture>().await;
            }

            #[tokio::test]
            async fn reasoning_and_metadata_commit_with_the_reply() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::reasoning_and_metadata_commit_with_the_reply::<$fixture>().await;
            }

            #[tokio::test]
            async fn reasoning_rows_normalize_nul_for_postgres_text() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::reasoning_rows_normalize_nul_for_postgres_text::<$fixture>().await;
            }

            #[tokio::test]
            async fn oversized_reasoning_rows_are_not_returned() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::oversized_reasoning_rows_are_not_returned::<$fixture>().await;
            }

            #[tokio::test]
            async fn reasoning_and_metadata_roll_back_with_the_append() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::reasoning_and_metadata_roll_back_with_the_append::<$fixture>().await;
            }

            #[tokio::test]
            async fn reasoning_and_metadata_survive_finish_and_rebuild() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::reasoning_and_metadata_survive_finish_and_rebuild::<$fixture>().await;
            }

            #[tokio::test]
            async fn auxiliary_secrets_bind_space_and_row_names() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::auxiliary_secrets_bind_space_and_row_names::<$fixture>().await;
            }

            #[tokio::test]
            async fn master_key_first_write_converges() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::master_key_first_write_converges::<$fixture>().await;
            }

            #[tokio::test]
            async fn push_subscription_replacement_is_atomic() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::push_subscription_replacement_is_atomic::<$fixture>().await;
            }

            #[tokio::test]
            async fn sessions_authenticate_and_revoke_idempotently() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::sessions_authenticate_and_revoke_idempotently::<$fixture>().await;
            }

            #[tokio::test]
            async fn passkeys_follow_their_sessions() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::passkeys_follow_their_sessions::<$fixture>().await;
            }

            #[tokio::test]
            async fn authenticator_codes_complete_once() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::authenticator_codes_complete_once::<$fixture>().await;
            }

            #[tokio::test]
            async fn invitations_claim_once_and_replay_commands() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::invitations_claim_once_and_replay_commands::<$fixture>().await;
            }

            #[tokio::test]
            async fn pairing_publishes_only_a_final_token() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::pairing_publishes_only_a_final_token::<$fixture>().await;
            }

            #[tokio::test]
            async fn hosting_enforces_accounts_memberships_quota_and_retention() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::hosting_enforces_accounts_memberships_quota_and_retention::<$fixture>()
                    .await;
            }
        }
    };
}

contract_tests!(sqlite, sqlite_fixture::SqliteFixture);
#[cfg(feature = "postgres")]
contract_tests!(postgres, postgres_fixture::PostgresFixture);
