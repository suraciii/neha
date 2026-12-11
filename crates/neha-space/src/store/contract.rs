//! Backend-neutral storage contracts.
//!
//! Each backend supplies one fixture. The test bodies below use only the public
//! store handles and domain types, so a second backend reuses every case.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::role::Role;
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha::time::Timestamp;
use serde_json::json;
use tempfile::TempDir;

use crate::home::Home;
use crate::identity::{
    Account, Identity, IdentityError, MAX_CODE_TRIES, MAX_DISPLAY_NAME_CHARS,
    MAX_LOCAL_TICKETS_PER_OWNER, MAX_PENDING_PER_SOURCE, PAIRING_TTL_SECS, PairingClaim,
    PairingState,
};
use crate::secrets::{Secrets, SecretsError};
use crate::store::read::{HistoryAuthor, HistorySearchRequest, HistoryWindowRequest};
use crate::store::{
    AppendRequest, MemberQuotaWrite, QuotaPolicyWrite, ReasoningRow, ReasoningWrite,
    RunMetadataWrite, SecretWrite, Store, StoreError, StoredChannelConnection,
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
}

#[cfg(feature = "postgres")]
static PG_CONTRACT_LOCK: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(())));

pub(super) trait ContractFixture {
    async fn open() -> ContractStores;

    /// Opens two distinct Spaces on the same backend (and same PostgreSQL
    /// schema/pool) to verify cross-Space isolation and RLS.
    async fn open_pair() -> (ContractStores, ContractStores);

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
    let account = identity
        .create_delegated_account("neha-host", "test:owner", "Owner", neha::role::Role::Owner)
        .await
        .unwrap();
    (account, String::new(), Id::new())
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

async fn secrets_for_batches_duplicates_chunks_and_isolates_spaces<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    assert_ne!(first.store.space_scope(), second.store.space_scope());

    // 1. Empty slice returns an empty map without error.
    let empty = first.store.secrets_for(&[]).await.unwrap();
    assert!(empty.is_empty());

    // 2. Batch with present, absent, and duplicate names returns exact ciphertexts.
    first
        .store
        .put_secret("mcp:a".to_owned(), b"cipher-a".to_vec())
        .await
        .unwrap();
    first
        .store
        .put_secret("mcp:b".to_owned(), b"cipher-b".to_vec())
        .await
        .unwrap();
    let batch = first
        .store
        .secrets_for(&[
            "mcp:a".to_owned(),
            "mcp:missing".to_owned(),
            "mcp:a".to_owned(),
            "mcp:b".to_owned(),
            "mcp:b".to_owned(),
        ])
        .await
        .unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(
        batch.get("mcp:a").map(Vec::as_slice),
        Some(&b"cipher-a"[..])
    );
    assert_eq!(
        batch.get("mcp:b").map(Vec::as_slice),
        Some(&b"cipher-b"[..])
    );

    // 3. Cross-Space isolation (proving `space_query` and PostgreSQL RLS on the
    // same `space_secrets` table).
    first
        .store
        .put_secret("mcp:shared".to_owned(), b"space-1-secret".to_vec())
        .await
        .unwrap();
    second
        .store
        .put_secret("mcp:shared".to_owned(), b"space-2-secret".to_vec())
        .await
        .unwrap();
    second
        .store
        .put_secret("mcp:only-second".to_owned(), b"second-only".to_vec())
        .await
        .unwrap();

    let first_view = first
        .store
        .secrets_for(&["mcp:shared".to_owned(), "mcp:only-second".to_owned()])
        .await
        .unwrap();
    assert_eq!(first_view.len(), 1);
    assert_eq!(
        first_view.get("mcp:shared").map(Vec::as_slice),
        Some(&b"space-1-secret"[..])
    );

    let second_view = second
        .store
        .secrets_for(&["mcp:shared".to_owned(), "mcp:a".to_owned()])
        .await
        .unwrap();
    assert_eq!(second_view.len(), 1);
    assert_eq!(
        second_view.get("mcp:shared").map(Vec::as_slice),
        Some(&b"space-2-secret"[..])
    );

    // 4. Multi-chunk batch (> 500 names) retrieves rows from both chunks.
    first
        .store
        .put_secret("chunk:0000".to_owned(), b"first-chunk".to_vec())
        .await
        .unwrap();
    first
        .store
        .put_secret("chunk:0504".to_owned(), b"second-chunk".to_vec())
        .await
        .unwrap();
    let chunk_names: Vec<String> = (0..505).map(|i| format!("chunk:{i:04}")).collect();
    let chunked = first.store.secrets_for(&chunk_names).await.unwrap();
    assert_eq!(chunked.len(), 2);
    assert_eq!(
        chunked.get("chunk:0000").map(Vec::as_slice),
        Some(&b"first-chunk"[..])
    );
    assert_eq!(
        chunked.get("chunk:0504").map(Vec::as_slice),
        Some(&b"second-chunk"[..])
    );
}

async fn secret_writes_commit_skip_replay_and_roll_back_atomically<F: ContractFixture>() {
    let fixture = F::open().await;
    let provider = Id::new();
    let server = Id::new();
    let user = Id::new();
    let provider_name = format!("provider:{provider}");
    let mcp_space = format!("mcp:{server}:space");
    let mcp_user = format!("mcp:{server}:{user}");
    let utf8_a = "pfx:日本語:a".to_owned();
    let utf8_b = "pfx:日本語:b".to_owned();
    let utf8_keep = "pfx:日本:keep".to_owned();

    // Commit Upsert writes atomically with an Event.
    let add_cmd = Id::new();
    let added = fixture
        .store
        .append(
            AppendRequest::new(add_cmd, "secret:add", vec![event()])
                .with_result(json!({"ok": true}))
                .with_secret_writes(vec![
                    SecretWrite::Upsert {
                        name: provider_name.clone(),
                        ciphertext: b"prov-v1".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: mcp_space.clone(),
                        ciphertext: b"mcp-space-v1".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: mcp_user.clone(),
                        ciphertext: b"mcp-user-v1".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: utf8_a.clone(),
                        ciphertext: b"utf8-a".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: utf8_b.clone(),
                        ciphertext: b"utf8-b".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: utf8_keep.clone(),
                        ciphertext: b"utf8-keep".to_vec(),
                    },
                ]),
        )
        .await
        .unwrap();
    assert!(!added.existing);
    let seq_after_add = fixture.store.last_seq().await.unwrap();
    assert_eq!(
        fixture.store.secret(&provider_name).await.unwrap(),
        Some(b"prov-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&mcp_space).await.unwrap(),
        Some(b"mcp-space-v1".to_vec())
    );

    // Replaying the same command skips secret_writes completely.
    let replayed = fixture
        .store
        .append(
            AppendRequest::new(add_cmd, "secret:add", vec![event()]).with_secret_writes(vec![
                SecretWrite::Delete {
                    name: provider_name.clone(),
                },
                SecretWrite::DeletePrefix {
                    prefix: format!("mcp:{server}:"),
                },
            ]),
        )
        .await
        .unwrap();
    assert!(replayed.existing);
    assert_eq!(fixture.store.last_seq().await.unwrap(), seq_after_add);
    assert_eq!(
        fixture.store.secret(&provider_name).await.unwrap(),
        Some(b"prov-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&mcp_space).await.unwrap(),
        Some(b"mcp-space-v1".to_vec())
    );

    // An injected failure before commit rolls back BOTH the Event and every SecretWrite.
    let rollback_cmd = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("secret:rollback");
    assert!(
        fixture
            .store
            .append(
                AppendRequest::new(rollback_cmd, "secret:rollback", vec![event()])
                    .with_secret_writes(vec![
                        SecretWrite::Upsert {
                            name: provider_name.clone(),
                            ciphertext: b"prov-v2".to_vec(),
                        },
                        SecretWrite::Delete {
                            name: mcp_user.clone(),
                        },
                        SecretWrite::DeletePrefix {
                            prefix: "pfx:日本語:".to_owned(),
                        },
                    ]),
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.store.last_seq().await.unwrap(), seq_after_add);
    assert!(fixture.store.command(rollback_cmd).await.unwrap().is_none());
    assert_eq!(
        fixture.store.secret(&provider_name).await.unwrap(),
        Some(b"prov-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&mcp_user).await.unwrap(),
        Some(b"mcp-user-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&utf8_a).await.unwrap(),
        Some(b"utf8-a".to_vec())
    );

    // Delete and DeletePrefix (both ASCII and multi-byte UTF-8) commit atomically.
    let delete_cmd = Id::new();
    let deleted = fixture
        .store
        .append(
            AppendRequest::new(delete_cmd, "secret:delete", vec![event()]).with_secret_writes(
                vec![
                    SecretWrite::Delete {
                        name: provider_name.clone(),
                    },
                    SecretWrite::DeletePrefix {
                        prefix: format!("mcp:{server}:"),
                    },
                    SecretWrite::DeletePrefix {
                        prefix: "pfx:日本語:".to_owned(),
                    },
                ],
            ),
        )
        .await
        .unwrap();
    assert!(!deleted.existing);
    assert_eq!(fixture.store.secret(&provider_name).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&mcp_space).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&mcp_user).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&utf8_a).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&utf8_b).await.unwrap(), None);
    assert_eq!(
        fixture.store.secret(&utf8_keep).await.unwrap(),
        Some(b"utf8-keep".to_vec()),
        "DeletePrefix must match character count, never delete shorter prefixes"
    );
}

async fn append_quota_policy_write_commits_skips_replay_and_rolls_back<F: ContractFixture>() {
    let fixture = F::open().await;
    let dep_model = Id::new();
    let admin = Id::new();
    fixture
        .store
        .set_quota_policy(&crate::billing::StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(500_000),
            default_deployment_model: Some(dep_model),
            updated_at: 100,
            updated_by: Some(admin),
        })
        .await
        .unwrap();

    // Failure before commit rolls back BOTH the Event and the clear.
    let seq_before = fixture.store.last_seq().await.unwrap();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("policy:rollback");
    assert!(
        fixture
            .store
            .append(
                AppendRequest::new(Id::new(), "policy:rollback", vec![event()])
                    .with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
                        updated_at: 200,
                        updated_by: Some(admin),
                    }),
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.store.last_seq().await.unwrap(), seq_before);
    let policy = fixture.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, Some(dep_model));
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // Commit clears default_deployment_model while preserving default_monthly_limit_micro_usd.
    let clear_cmd = Id::new();
    let cleared = fixture
        .store
        .append(
            AppendRequest::new(clear_cmd, "policy:clear", vec![event()]).with_quota_policy_write(
                QuotaPolicyWrite::ClearDefaultDeploymentModel {
                    updated_at: 300,
                    updated_by: Some(admin),
                },
            ),
        )
        .await
        .unwrap();
    assert!(!cleared.existing);
    let policy = fixture.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, None);
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // Replay of the same command does not re-apply the clear.
    let other_dep = Id::new();
    fixture
        .store
        .set_quota_policy(&crate::billing::StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(500_000),
            default_deployment_model: Some(other_dep),
            updated_at: 400,
            updated_by: Some(admin),
        })
        .await
        .unwrap();
    let replayed = fixture
        .store
        .append(
            AppendRequest::new(clear_cmd, "policy:clear", vec![event()]).with_quota_policy_write(
                QuotaPolicyWrite::ClearDefaultDeploymentModel {
                    updated_at: 500,
                    updated_by: Some(admin),
                },
            ),
        )
        .await
        .unwrap();
    assert!(replayed.existing);
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_deployment_model,
        Some(other_dep)
    );
}

async fn command_quota_writes_commit_replay_conflict_and_roll_back<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let member = Id::new();
    let dep_model = Id::new();

    // Policy rollback leaves neither policy nor command row.
    let rolled_cmd = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("quota-policy:rollback");
    assert!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: Some(1_000_000),
                    updated_at: 10,
                    updated_by: Some(owner),
                },
                rolled_cmd,
                "quota-policy:rollback",
                json!({"default_monthly_limit_micro_usd": 1_000_000}),
            )
            .await
            .is_err()
    );
    assert!(fixture.store.command(rolled_cmd).await.unwrap().is_none());
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        None
    );

    // Commit monthly limit, then commit deployment default; neither clobbers the other.
    let limit_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: Some(1_000_000),
                    updated_at: 20,
                    updated_by: Some(owner),
                },
                limit_cmd,
                "quota-policy:limit",
                json!({"limit": 1_000_000}),
            )
            .await
            .unwrap()
            .is_none()
    );
    let dep_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultDeploymentModel {
                    model: dep_model,
                    updated_at: 30,
                    updated_by: Some(owner),
                },
                dep_cmd,
                "quota-policy:dep",
                json!({"default_model": dep_model}),
            )
            .await
            .unwrap()
            .is_none()
    );
    let policy = fixture.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(1_000_000));
    assert_eq!(policy.default_deployment_model, Some(dep_model));

    // Replaying limit_cmd skips mutation and returns the recorded result.
    let replay = fixture
        .store
        .set_quota_policy_with_command(
            QuotaPolicyWrite::SetDefaultMonthlyLimit {
                monthly_limit_micro_usd: Some(9_999_999),
                updated_at: 40,
                updated_by: Some(owner),
            },
            limit_cmd,
            "quota-policy:limit",
            json!({"limit": 9_999_999}),
        )
        .await
        .unwrap()
        .expect("replay returns stored record");
    assert_eq!(replay.result, Some(json!({"limit": 1_000_000})));
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        Some(1_000_000)
    );

    // Reusing limit_cmd with a different fingerprint conflicts without mutating policy.
    assert!(matches!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: None,
                    updated_at: 50,
                    updated_by: Some(owner),
                },
                limit_cmd,
                "quota-policy:different",
                json!({}),
            )
            .await,
        Err(StoreError::IdempotencyConflict(id)) if id == limit_cmd
    ));
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        Some(1_000_000)
    );

    // Member quota rollback leaves neither row nor command.
    let member_rollback = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("member-quota:rollback");
    assert!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Upsert(crate::billing::StoredMemberQuota {
                    user_id: member,
                    mode: neha::surface::MemberQuotaMode::Custom,
                    monthly_limit_micro_usd: Some(250_000),
                    updated_at: 60,
                    updated_by: owner,
                }),
                member_rollback,
                "member-quota:rollback",
                json!({"ok": true}),
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .store
            .command(member_rollback)
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.store.member_quotas().await.unwrap().is_empty());

    // Member quota commit, replay, conflict, and atomic delete.
    let member_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Upsert(crate::billing::StoredMemberQuota {
                    user_id: member,
                    mode: neha::surface::MemberQuotaMode::Custom,
                    monthly_limit_micro_usd: Some(250_000),
                    updated_at: 70,
                    updated_by: owner,
                }),
                member_cmd,
                "member-quota:set",
                json!({"member": member, "limit": 250_000}),
            )
            .await
            .unwrap()
            .is_none()
    );
    let member_replay = fixture
        .store
        .set_member_quota_with_command(
            MemberQuotaWrite::Delete { user: member },
            member_cmd,
            "member-quota:set",
            json!({"member": member, "limit": null}),
        )
        .await
        .unwrap()
        .expect("replay returns stored record");
    assert_eq!(
        member_replay.result,
        Some(json!({"member": member, "limit": 250_000}))
    );
    assert_eq!(fixture.store.member_quotas().await.unwrap().len(), 1);

    assert!(matches!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Delete { user: member },
                member_cmd,
                "member-quota:other",
                json!({}),
            )
            .await,
        Err(StoreError::IdempotencyConflict(id)) if id == member_cmd
    ));
    assert_eq!(fixture.store.member_quotas().await.unwrap().len(), 1);

    let delete_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Delete { user: member },
                delete_cmd,
                "member-quota:delete",
                json!({"deleted": true}),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.store.member_quotas().await.unwrap().is_empty());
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

fn channel_connection(user: Id, kind: &str) -> StoredChannelConnection {
    StoredChannelConnection {
        id: Id::new(),
        user_id: user,
        channel_kind: kind.to_owned(),
        target_bot_id: Some(Id::new()),
        external_bot_id: "bot@external.example".to_owned(),
        external_user_id: "user@external.example".to_owned(),
        base_url: "https://channel.example".to_owned(),
        sync_cursor: "cursor-one".to_owned(),
        last_context_token: "context-one".to_owned(),
        last_inbound_at: Some(1_000),
        sync_mode: "smart".to_owned(),
        status: "active".to_owned(),
        token_generation: 1,
        paused_until: None,
        last_error: None,
        poller_pod_id: None,
        poller_lease_until: None,
        created_at: 100,
        updated_at: 100,
    }
}

async fn channel_connections_round_trip_and_unique_user<F: ContractFixture>() {
    let fixture = F::open().await;
    let alice = Id::new();
    let bob = Id::new();
    let mut first = channel_connection(alice, "weixin");
    fixture
        .store
        .save_channel_connection(first.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        Some(first.clone())
    );

    // The same channel kind may serve different Users.
    let second = channel_connection(bob, "weixin");
    fixture
        .store
        .save_channel_connection(second.clone())
        .await
        .unwrap();
    let stored = fixture.store.channel_connections().await.unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored.contains(&first));
    assert!(stored.contains(&second));

    // Saving the same identifier updates the row instead of conflicting.
    first.sync_cursor = "cursor-two".to_owned();
    first.updated_at = 200;
    fixture
        .store
        .save_channel_connection(first.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        Some(first)
    );

    // One User owns one connection per kind, so another identifier conflicts.
    assert!(
        fixture
            .store
            .save_channel_connection(channel_connection(alice, "weixin"))
            .await
            .is_err()
    );
    assert_eq!(fixture.store.channel_connections().await.unwrap().len(), 2);
}

async fn channel_connection_upsert_replaces_every_field<F: ContractFixture>() {
    let fixture = F::open().await;
    let original = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(original.clone())
        .await
        .unwrap();

    let replaced = StoredChannelConnection {
        id: original.id,
        user_id: Id::new(),
        channel_kind: "telegram".to_owned(),
        target_bot_id: None,
        external_bot_id: "other-bot@external.example".to_owned(),
        external_user_id: "other-user@external.example".to_owned(),
        base_url: "https://other.example".to_owned(),
        sync_cursor: "cursor-replaced".to_owned(),
        last_context_token: "context-replaced".to_owned(),
        last_inbound_at: Some(2_000),
        sync_mode: "wechat_only".to_owned(),
        status: "paused".to_owned(),
        token_generation: 9,
        paused_until: Some(3_000),
        last_error: Some("reauth required".to_owned()),
        poller_pod_id: Some("pod-one".to_owned()),
        poller_lease_until: Some(4_000),
        created_at: 500,
        updated_at: 600,
    };
    fixture
        .store
        .save_channel_connection(replaced.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(original.id).await.unwrap(),
        Some(replaced)
    );
    assert_eq!(fixture.store.channel_connections().await.unwrap().len(), 1);
}

async fn channel_run_origin_is_idempotent_and_deleted_with_connection<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let run = Id::new();
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);

    fixture
        .store
        .record_channel_run_origin(run, connection.id)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_run_origin(run, connection.id)
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_run_origin(run).await.unwrap(),
        Some(connection.id)
    );
    assert_eq!(
        fixture
            .store
            .delete_channel_run_origins(connection.id)
            .await
            .unwrap(),
        1
    );
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);

    // Deleting the connection removes its origins in the same transaction.
    fixture
        .store
        .record_channel_run_origin(run, connection.id)
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_connection(connection.id)
        .await
        .unwrap();
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);
    assert_eq!(
        fixture
            .store
            .delete_channel_run_origins(connection.id)
            .await
            .unwrap(),
        0
    );
}

async fn channel_connection_claim_respects_lease<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let lease_us = 60_000_000;
    #[cfg(feature = "postgres")]
    let postgres = fixture.store.space_lease().is_some();
    #[cfg(not(feature = "postgres"))]
    let postgres = false;

    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, "pod-a", lease_us)
            .await
            .unwrap()
    );
    let claimed = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.poller_pod_id.as_deref(), Some("pod-a"));
    assert!(claimed.poller_lease_until.is_some());

    // PostgreSQL fences a live lease; a single-process SQLite Space owns it.
    let contested = fixture
        .store
        .claim_channel_connection(connection.id, "pod-b", lease_us)
        .await
        .unwrap();
    assert_eq!(contested, !postgres);
    let claimed = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        claimed.poller_pod_id.as_deref(),
        Some(if postgres { "pod-a" } else { "pod-b" })
    );

    // An expired lease is claimable by another Pod on either backend.
    let mut expired = claimed;
    expired.poller_lease_until = Some(Timestamp::now().as_microseconds() - 1_000_000);
    fixture
        .store
        .save_channel_connection(expired)
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, "pod-b", lease_us)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(connection.id)
            .await
            .unwrap()
            .unwrap()
            .poller_pod_id
            .as_deref(),
        Some("pod-b")
    );

    // A disabled connection is never claimable.
    let mut disabled = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    disabled.status = "disabled".to_owned();
    fixture
        .store
        .save_channel_connection(disabled)
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .claim_channel_connection(connection.id, "pod-c", lease_us)
            .await
            .unwrap()
    );
}

async fn channel_narrow_updates_respect_generation_and_track_inbound<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();

    // The cursor is owned by the poller and only advances for its lease.
    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, "pod-a", 60_000_000)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .update_channel_cursor(
                connection.id,
                connection.token_generation,
                "pod-a".to_owned(),
                "cursor-1".to_owned()
            )
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .update_channel_cursor(
                connection.id,
                connection.token_generation,
                "pod-b".to_owned(),
                "stale".to_owned()
            )
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .update_channel_cursor(
                connection.id,
                connection.token_generation + 1,
                "pod-a".to_owned(),
                "stale".to_owned()
            )
            .await
            .unwrap()
    );
    let stored = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.sync_cursor, "cursor-1");
    assert!(
        fixture
            .store
            .update_channel_status(
                connection.id,
                connection.token_generation,
                "paused".to_owned(),
                Some("testing".to_owned()),
                Some(1),
            )
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .update_channel_status(
                connection.id,
                connection.token_generation + 1,
                "active".to_owned(),
                None,
                None,
            )
            .await
            .unwrap()
    );

    // The final tag assignment persists, so a restart cannot hand an old
    // card's number to a newer Approval.
    let approval_a = Id::new();
    let approval_b = Id::new();
    assert!(
        fixture
            .store
            .channel_approval_tag(connection.id, approval_a)
            .await
            .unwrap()
            .is_none()
    );
    fixture
        .store
        .record_channel_approval_tag(connection.id, approval_a, "#A100".to_owned(), 1)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_approval_tag(connection.id, approval_b, "#A100".to_owned(), 1)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .channel_approval_tag(connection.id, approval_a)
            .await
            .unwrap()
            .as_deref(),
        Some("#A100")
    );
    assert!(
        fixture
            .store
            .channel_approval_tag(connection.id, approval_b)
            .await
            .unwrap()
            .is_none(),
        "a colliding tag does not steal another Approval"
    );
    fixture
        .store
        .record_channel_approval_tag(connection.id, approval_b, "#A101".to_owned(), 1)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .channel_approval_for_tag(connection.id, "#A100".to_owned())
            .await
            .unwrap(),
        Some(approval_a)
    );
    assert_eq!(
        fixture
            .store
            .channel_approval_for_tag(connection.id, "#A101".to_owned())
            .await
            .unwrap(),
        Some(approval_b)
    );

    // A pause resumes only after its deadline; an active row needs no resume.
    let now = neha::time::Timestamp::now().as_microseconds();
    assert!(
        fixture
            .store
            .resume_channel_inbound(connection.id, connection.token_generation, now)
            .await
            .unwrap(),
        "an expired pause resumes"
    );
    fixture
        .store
        .update_channel_status(
            connection.id,
            connection.token_generation,
            "paused".to_owned(),
            None,
            Some(now + 3_600_000_000),
        )
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .resume_channel_inbound(connection.id, connection.token_generation, now)
            .await
            .unwrap(),
        "a future pause stays paused"
    );

    // One external message routes at most once, then the connection delete
    // removes the marker with the row.
    assert!(
        !fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-1".to_owned(), 1)
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .begin_channel_inbound(connection.id, "message-1".to_owned(), 1)
            .await
            .unwrap(),
        "a second claim is refused"
    );
    fixture
        .store
        .mark_channel_inbound(
            connection.id,
            "message-1".to_owned(),
            "routed".to_owned(),
            1,
        )
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
    fixture
        .store
        .unmark_channel_inbound(connection.id, "message-1".to_owned())
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
    fixture
        .store
        .mark_channel_inbound(
            connection.id,
            "message-1".to_owned(),
            "routed".to_owned(),
            1,
        )
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_connection(connection.id)
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
}

async fn disable_channel_connections_for_user_returns_ids<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let other = Id::new();
    let first = channel_connection(user, "weixin");
    let second = channel_connection(user, "telegram");
    let foreign = channel_connection(other, "weixin");
    for connection in [&first, &second, &foreign] {
        fixture
            .store
            .save_channel_connection(connection.clone())
            .await
            .unwrap();
    }

    let mut disabled = fixture
        .store
        .disable_channel_connections_for_user(user)
        .await
        .unwrap();
    disabled.sort();
    let mut expected = vec![first.id, second.id];
    expected.sort();
    assert_eq!(disabled, expected);
    assert!(
        fixture
            .store
            .disable_channel_connections_for_user(user)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(first.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "disabled"
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(second.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "disabled"
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(foreign.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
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

async fn identity_accounts_tickets_tokens_and_pairing_contract<F: ContractFixture>() {
    let fixture = F::open().await;
    let id = &fixture.identity;

    // Accounts & delegated identities.
    assert_eq!(id.owner_account().await.unwrap(), None);
    let too_long = "x".repeat(MAX_DISPLAY_NAME_CHARS + 1);
    for bad in ["   ", too_long.as_str()] {
        let err = id
            .create_delegated_account("issuer-a", "sub-bad", bad, Role::Owner)
            .await
            .unwrap_err();
        assert!(matches!(err, IdentityError::InvalidName));
    }

    let owner = id
        .create_delegated_account("issuer-a", "sub-owner", " Ada ", Role::Owner)
        .await
        .unwrap();
    assert_eq!(
        (owner.display_name.as_str(), owner.role, owner.is_admin),
        ("Ada", Role::Owner, true)
    );
    assert_eq!(id.owner_account().await.unwrap(), Some(owner.clone()));
    assert_eq!(
        id.create_delegated_account("issuer-a", "sub-owner", "Ignored", Role::Owner)
            .await
            .unwrap(),
        owner
    );
    assert!(matches!(
        id.create_delegated_account("issuer-a", "sub-owner-2", "Second", Role::Owner)
            .await,
        Err(IdentityError::AlreadyInitialized)
    ));

    let member = id
        .create_delegated_account("issuer-a", "sub-member", "Grace", Role::Member)
        .await
        .unwrap();
    assert_eq!((member.role, member.is_admin), (Role::Member, false));
    assert!(matches!(
        id.create_delegated_account("issuer-a", "sub-dup", "Grace", Role::Member)
            .await,
        Err(IdentityError::NameTaken)
    ));

    let mut ids = id.account_ids().await.unwrap();
    ids.sort();
    let mut expected_ids = vec![owner.id, member.id];
    expected_ids.sort();
    assert_eq!(ids, expected_ids);
    assert_eq!(
        id.account_roles().await.unwrap(),
        HashMap::from([(owner.id, Role::Owner), (member.id, Role::Member)])
    );
    assert!(id.set_role(member.id, Role::Admin).await.unwrap());
    assert!(!id.set_role(member.id, Role::Admin).await.unwrap());
    let promoted = id
        .delegated_account("issuer-a", "sub-member")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((promoted.role, promoted.is_admin), (Role::Admin, true));
    assert_eq!(
        id.sync_roles(&[(owner.id, Role::Owner), (member.id, Role::Member)])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        id.account_roles().await.unwrap(),
        HashMap::from([(owner.id, Role::Owner), (member.id, Role::Member)])
    );
    assert_eq!(
        id.delegated_accounts("issuer-a").await.unwrap(),
        HashMap::from([
            ("sub-owner".to_owned(), owner.id),
            ("sub-member".to_owned(), member.id)
        ])
    );
    assert!(
        id.delegated_accounts("issuer-other")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        id.delegated_subject(member.id).await.unwrap().as_deref(),
        Some("sub-member")
    );
    id.forget_delegated_account(member.id).await.unwrap();
    assert_eq!(
        id.delegated_account("issuer-a", "sub-member")
            .await
            .unwrap(),
        None
    );
    assert_eq!(id.delegated_subject(member.id).await.unwrap(), None);
    assert_eq!(id.account_ids().await.unwrap(), vec![owner.id]);

    // Local tickets.
    let ttl = Duration::from_secs(600);
    let single_hash = id
        .remember_local_ticket("ticket-single", owner.id, ttl)
        .await
        .unwrap();
    assert_eq!(
        id.claim_local_ticket("ticket-single").await.unwrap(),
        Some((owner.id, single_hash))
    );
    assert_eq!(id.claim_local_ticket("ticket-single").await.unwrap(), None);

    let mut issued = Vec::new();
    for i in 0..(MAX_LOCAL_TICKETS_PER_OWNER + 2) {
        let ticket = format!("ticket-cap-{i}");
        let hash = id
            .remember_local_ticket(&ticket, owner.id, ttl)
            .await
            .unwrap();
        issued.push((ticket, hash));
    }
    let mut claimed = 0_i64;
    for (ticket, expected_hash) in issued {
        if let Some((claimed_owner, hash)) = id.claim_local_ticket(&ticket).await.unwrap() {
            assert_eq!((claimed_owner, hash), (owner.id, expected_hash));
            claimed += 1;
        }
    }
    assert_eq!(claimed, MAX_LOCAL_TICKETS_PER_OWNER);

    id.remember_local_ticket("ticket-clear", owner.id, ttl)
        .await
        .unwrap();
    id.clear_local_tickets().await.unwrap();
    assert_eq!(id.claim_local_ticket("ticket-clear").await.unwrap(), None);

    // Computer tokens.
    let (recorded, ensured, forgotten) = (Id::new(), Id::new(), Id::new());
    id.record_computer_token(recorded, "tok-recorded")
        .await
        .unwrap();
    assert_eq!(
        id.authenticate_computer("tok-recorded").await.unwrap(),
        Some(recorded)
    );
    assert_eq!(id.authenticate_computer("tok-unknown").await.unwrap(), None);

    id.ensure_computer_token(ensured, "tok-ensured")
        .await
        .unwrap();
    id.ensure_computer_token(Id::new(), "tok-ensured")
        .await
        .unwrap();
    assert_eq!(
        id.authenticate_computer("tok-ensured").await.unwrap(),
        Some(ensured)
    );

    id.record_computer_token(forgotten, "tok-forgotten")
        .await
        .unwrap();
    id.forget_computer_token("tok-forgotten").await.unwrap();
    assert_eq!(
        id.authenticate_computer("tok-forgotten").await.unwrap(),
        None
    );

    assert_eq!(
        id.forget_unrecorded_computer_tokens(&[recorded])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        id.authenticate_computer("tok-recorded").await.unwrap(),
        Some(recorded)
    );
    assert_eq!(id.authenticate_computer("tok-ensured").await.unwrap(), None);

    // Pairing & revocation.
    let mut limited = Vec::new();
    for i in 0..MAX_PENDING_PER_SOURCE {
        let p = id
            .begin_pairing_from(
                "src-limit",
                "Machine",
                "/ws",
                &format!("lt-{i}"),
                &format!("lp-{i}"),
            )
            .await
            .unwrap();
        limited.push(p);
    }
    assert!(matches!(
        id.begin_pairing_from("src-limit", "Overflow", "/ws", "ov-tok", "ov-poll")
            .await,
        Err(IdentityError::TooManyPending)
    ));
    for _ in 0..MAX_CODE_TRIES {
        let req = id.pairing_request(&limited[0].code).await.unwrap().unwrap();
        assert_eq!(req.device, limited[0].device);
    }
    assert_eq!(id.pairing_request(&limited[0].code).await.unwrap(), None);

    let started = id
        .begin_pairing("Laptop", "/repo", "pair-token", "pair-poll")
        .await
        .unwrap();
    let paired = Id::new();
    assert_eq!(
        id.pairing(&started.device, "pair-poll").await.unwrap(),
        Some(PairingState::Pending)
    );
    assert!(
        id.reserve_pairing(&started.code, owner.id, paired)
            .await
            .unwrap()
    );
    assert_eq!(
        id.pairing(&started.device, "pair-poll").await.unwrap(),
        Some(PairingState::Pending)
    );
    assert_eq!(
        id.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner: owner.id,
            computer: paired,
            finalized: false
        }]
    );
    assert!(id.release_pairing(owner.id, paired).await.unwrap());
    assert!(!id.release_pairing(owner.id, paired).await.unwrap());
    assert!(id.pairing_claims().await.unwrap().is_empty());

    assert!(
        id.reserve_pairing(&started.code, owner.id, paired)
            .await
            .unwrap()
    );
    assert!(id.finalize_pairing(owner.id, paired).await.unwrap());
    assert!(id.finalize_pairing(owner.id, paired).await.unwrap());
    assert!(!id.finalize_pairing(owner.id, Id::new()).await.unwrap());
    assert_eq!(
        id.pairing(&started.device, "pair-poll").await.unwrap(),
        Some(PairingState::Approved { computer: paired })
    );
    assert_eq!(
        id.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner: owner.id,
            computer: paired,
            finalized: true
        }]
    );

    let dup = id
        .begin_pairing_from("src-dup", "Desktop", "/repo", "pair-token", "dup-poll")
        .await
        .unwrap();
    assert!(matches!(
        id.reserve_pairing(&dup.code, owner.id, Id::new()).await,
        Err(IdentityError::TokenTaken)
    ));

    assert!(id.revoke_computer(paired).await.unwrap());
    assert!(!id.revoke_computer(paired).await.unwrap());
    assert_eq!(id.authenticate_computer("pair-token").await.unwrap(), None);
    assert!(id.pairing_claims().await.unwrap().is_empty());
    assert_eq!(
        id.pairing(&started.device, "pair-poll").await.unwrap(),
        None
    );
    assert_eq!(id.pairing(&dup.device, "dup-poll").await.unwrap(), None);
}

/// The cursors one seeded history keeps for its assertions.
struct HistoryContract {
    chat: Id,
    thread_one: Id,
    thread_two: Id,
    message_one: Seq,
    message_two: Seq,
    message_three: Seq,
    message_four: Seq,
    message_five: Seq,
}

/// The fixed event time one seeded history uses, offset from the Unix epoch in
/// seconds so no assertion depends on the wall clock.
fn history_at(seconds: i64) -> Timestamp {
    Timestamp::from_microseconds(1_700_000_000_000_000 + seconds * 1_000_000).unwrap()
}

/// Appends one Message to the seeded Group and returns its cursor.
async fn append_history_message(
    store: &Store,
    fingerprint: &str,
    draft: EventDraft,
    at: Timestamp,
) -> Seq {
    store
        .append(AppendRequest::new(Id::new(), fingerprint.to_owned(), vec![draft]).with_at(at))
        .await
        .unwrap()
        .events[0]
        .seq
}

/// Seeds one Group whose Messages exercise every search and window filter.
async fn seed_history<F: ContractFixture>() -> (ContractStores, HistoryContract) {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let other_group = Id::new();
    let (one, two, three, four, five, decoy) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:conversation",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "History"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": other_group, "owner": owner, "name": "Other"}),
                    ),
                ],
            )
            .with_at(history_at(0)),
        )
        .await
        .unwrap();
    let message_one = append_history_message(
        &fixture.store,
        "history:message:one",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": one, "chat": group, "text": "Blue latte with oat milk"}),
        ),
        history_at(10),
    )
    .await;
    let message_two = append_history_message(
        &fixture.store,
        "history:message:two",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({
                "message": two,
                "chat": group,
                "text": "Served 部署 脚本 with a blue latte",
                "reply_to": one,
            }),
        )
        .acting(owner),
        history_at(20),
    )
    .await;
    let message_three = append_history_message(
        &fixture.store,
        "history:message:three",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": three,
                "chat": group,
                "text": "部署 the 脚本 before the latte",
            }),
        ),
        history_at(30),
    )
    .await;
    let message_four = append_history_message(
        &fixture.store,
        "history:message:four",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": four, "chat": group, "text": r#"mocha 100%_raw\path "quoted" 部署中"#}),
        ),
        history_at(40),
    )
    .await;
    let message_five = append_history_message(
        &fixture.store,
        "history:message:five",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({"message": five, "chat": group, "text": "blue skies ahead"}),
        )
        .acting(owner),
        history_at(50),
    )
    .await;
    // Matching words in another Conversation must never leak into search,
    // window, or Thread-activity queries on either backend.
    let _other_message = append_history_message(
        &fixture.store,
        "history:message:other",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": decoy, "chat": other_group, "text": "Blue latte elsewhere"}),
        ),
        history_at(60),
    )
    .await;
    fixture.store.rebuild_projections().await.unwrap();
    (
        fixture,
        HistoryContract {
            chat: group,
            thread_one: one,
            thread_two: three,
            message_one,
            message_two,
            message_three,
            message_four,
            message_five,
        },
    )
}

/// Returns one Group's Thread activity at one cursor (order unspecified).
async fn group_activity(store: &Store, group: Id, max_seq: Seq) -> Vec<(Id, Seq, u32)> {
    store
        .reader()
        .group_thread_activity(crate::store::read::ThreadActivityRequest { group, max_seq })
        .await
        .unwrap()
        .into_iter()
        .map(|activity| (activity.thread, activity.last_seq, activity.reply_count))
        .collect()
}

/// A Message whose File name holds the words matches even when its text does
/// not, and one page never skips the carrier.
async fn history_search_matches_a_file_name_on_its_carrier<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let group = Id::new();
    let other_group = Id::new();
    let file = Id::new();
    let one = Id::new();
    let two = Id::new();
    let three = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:file:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Files"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": other_group, "owner": owner, "name": "OtherFiles"}),
                    ),
                ],
            )
            .with_at(history_at(0)),
        )
        .await
        .unwrap();
    let _message_one = append_history_message(
        &fixture.store,
        "history:file:one",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": one, "chat": group, "text": "an attachment follows"}),
        ),
        history_at(10),
    )
    .await;
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:file:added",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": group,
                        "name": "quarterly-blue-latte-notes.md",
                        "media_type": "text/markdown",
                        "size": 12,
                        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                    }),
                )],
            )
            .with_at(history_at(20)),
        )
        .await
        .unwrap();
    let message_two = append_history_message(
        &fixture.store,
        "history:file:two",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": two, "chat": group, "text": "the attachment is here", "file": file}),
        ),
        history_at(30),
    )
    .await;
    let message_three = append_history_message(
        &fixture.store,
        "history:file:three",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": three, "chat": group, "text": "blue latte without a file"}),
        ),
        history_at(40),
    )
    .await;
    // Reusing the same File id in another Conversation overwrites single-key
    // `proj_files` but must leave `proj_file_scopes` intact for `group`.
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:file:reused",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": other_group,
                        "name": "unrelated.txt",
                        "media_type": "text/plain",
                        "size": 12,
                        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                    }),
                )],
            )
            .with_at(history_at(45)),
        )
        .await
        .unwrap();
    fixture.store.rebuild_projections().await.unwrap();
    let max = fixture.store.last_seq().await.unwrap();

    // The carrier matches through its File name, newest first with the text
    // match after it.
    let request = history_search(group, max, &["blue", "latte"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [message_three, message_two]
    );
    // Cross-field splits (one word only in text, one only in filename) do not
    // match on either backend.
    let request = history_search(group, max, &["attachment", "notes"]);
    assert!(search_history(&fixture.store, request).await.is_empty());
    // The carrier answers with its File so the Model can name it.
    let matches = fixture
        .store
        .reader()
        .search_conversation_history(history_search(group, max, &["notes"]))
        .await
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].seq, message_two);
    assert_eq!(matches[0].file, Some(file));

    // A page never skips the carrier: the limit keeps the newest, and the
    // cursor reads the older carrier.
    let mut request = history_search(group, max, &["blue", "latte"]);
    request.limit = 1;
    assert_eq!(
        search_history(&fixture.store, request).await,
        [message_three]
    );
    let mut request = history_search(group, max, &["blue", "latte"]);
    request.limit = 1;
    request.before_seq = Some(message_three);
    assert_eq!(search_history(&fixture.store, request).await, [message_two]);
}

async fn history_thread_activity_stops_at_the_cutoff<F: ContractFixture>() {
    let (fixture, history) = seed_history::<F>().await;
    let group = history.chat;
    let max = fixture.store.last_seq().await.unwrap();

    // One root and one reply in the first Thread; each later root starts its
    // own Thread.
    let activity = group_activity(&fixture.store, group, max).await;
    assert!(
        activity
            .iter()
            .any(|(thread, seq, count)| *thread == history.thread_one
                && *seq == history.message_two
                && *count == 1),
        "the first Thread holds its reply: {activity:?}"
    );
    assert!(
        activity
            .iter()
            .any(|(thread, seq, count)| *thread == history.thread_two
                && *seq == history.message_three
                && *count == 0),
        "the second Thread holds its root: {activity:?}"
    );
    assert_eq!(
        activity.len(),
        4,
        "every Thread root is listed: {activity:?}"
    );

    // A bound before the reply shows the Thread's older state, and a Thread
    // that did not exist yet is absent.
    let activity = group_activity(&fixture.store, group, history.message_one).await;
    assert_eq!(
        activity,
        [(history.thread_one, history.message_one, 0)],
        "only the first Thread existed at the earlier cursor"
    );
    let activity = group_activity(&fixture.store, group, history.message_three).await;
    assert!(
        activity
            .iter()
            .any(|(thread, seq, count)| *thread == history.thread_one
                && *seq == history.message_two
                && *count == 1),
        "the reply stays inside the bound: {activity:?}"
    );
    assert!(
        activity
            .iter()
            .any(|(thread, seq, _)| *thread == history.thread_two && *seq == history.message_three),
        "the second Thread's root is inside the bound: {activity:?}"
    );
    assert_eq!(
        activity.len(),
        2,
        "Threads recorded after the bound are absent: {activity:?}"
    );
}

fn history_search(chat: Id, max_seq: Seq, terms: &[&str]) -> HistorySearchRequest {
    HistorySearchRequest {
        chat,
        terms: terms.iter().map(|term| (*term).to_owned()).collect(),
        thread: None,
        author: None,
        since: None,
        until: None,
        before_seq: None,
        max_seq,
        limit: 20,
    }
}

async fn search_history(store: &Store, request: HistorySearchRequest) -> Vec<Seq> {
    store
        .reader()
        .search_conversation_history(request)
        .await
        .unwrap()
        .into_iter()
        .map(|message| message.seq)
        .collect()
}

fn history_window(chat: Id, max_seq: Seq, limit: usize) -> HistoryWindowRequest {
    HistoryWindowRequest {
        chat,
        thread: None,
        around_seq: None,
        after_seq: None,
        before_seq: None,
        max_seq,
        limit,
    }
}

async fn read_history(store: &Store, request: HistoryWindowRequest) -> Vec<Seq> {
    store
        .reader()
        .read_conversation_window(request)
        .await
        .unwrap()
        .into_iter()
        .map(|message| message.seq)
        .collect()
}

async fn history_search_holds_every_word_author_time_and_cursor<F: ContractFixture>() {
    let (fixture, history) = seed_history::<F>().await;
    let chat = history.chat;
    let max = fixture.store.last_seq().await.unwrap();

    // Every word must appear; the newest match comes first.
    let request = history_search(chat, max, &["blue", "latte"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_two, history.message_one]
    );
    let request = history_search(chat, max, &["latte"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [
            history.message_three,
            history.message_two,
            history.message_one
        ]
    );
    // No Message holds both words, so the AND fails even though each matches.
    let request = history_search(chat, max, &["blue", "mocha"]);
    assert!(search_history(&fixture.store, request).await.is_empty());
    // Two-character words bypass the trigram prefilter and still match.
    let request = history_search(chat, max, &["部署", "脚本"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_three, history.message_two]
    );
    // LIKE wildcards, backslashes, quotes, and 3-char CJK trigrams match
    // literally on both SQLite FTS5 and PostgreSQL.
    let request = history_search(chat, max, &[r#"100%_raw\path"#, r#""quoted""#, "部署中"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_four]
    );
    // Unescaped `%` or `_` would match "blue" in message_one/two/five.
    for literal in ["bl%e", "bl_e"] {
        let request = history_search(chat, max, &[literal]);
        assert!(
            search_history(&fixture.store, request).await.is_empty(),
            "literal wildcard {literal:?} must not match as a LIKE pattern"
        );
    }

    // One writer kind at a time.
    let mut request = history_search(chat, max, &["blue"]);
    request.author = Some(HistoryAuthor::Bot);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_five, history.message_two]
    );
    let mut request = history_search(chat, max, &["blue"]);
    request.author = Some(HistoryAuthor::User);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_one]
    );

    // One Thread at a time.
    let mut request = history_search(chat, max, &["latte"]);
    request.thread = Some(history.thread_one);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_two, history.message_one]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.thread = Some(history.thread_two);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_three]
    );

    // Time bounds are inclusive microseconds.
    let mut request = history_search(chat, max, &["latte"]);
    request.since = Some(history_at(20));
    request.until = Some(history_at(30));
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_three, history.message_two]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.until = Some(history_at(10));
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_one]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.since = Some(history_at(30));
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_three]
    );

    // `before_seq` is strictly older; the Run cutoff is inclusive.
    let mut request = history_search(chat, max, &["latte"]);
    request.before_seq = Some(history.message_two);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_one]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.before_seq = Some(history.message_three);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_two, history.message_one]
    );
    let request = history_search(chat, history.message_two, &["latte"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_two, history.message_one]
    );
    let request = history_search(chat, history.message_one, &["latte"]);
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_one]
    );

    // The limit keeps the newest matches.
    let mut request = history_search(chat, max, &["latte"]);
    request.limit = 1;
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_three]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.limit = 2;
    assert_eq!(
        search_history(&fixture.store, request).await,
        [history.message_three, history.message_two]
    );
}

async fn history_window_reads_around_after_before_and_the_cutoff<F: ContractFixture>() {
    let (fixture, history) = seed_history::<F>().await;
    let chat = history.chat;
    let max = fixture.store.last_seq().await.unwrap();

    // Around: half at or before the centre, the rest after it, ascending.
    let mut request = history_window(chat, max, 4);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [
            history.message_one,
            history.message_two,
            history.message_three,
            history.message_four
        ]
    );
    let mut request = history_window(chat, max, 3);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [
            history.message_two,
            history.message_three,
            history.message_four
        ]
    );
    // A one-Message window still holds the centre.
    let mut request = history_window(chat, max, 1);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_two]
    );
    let mut request = history_window(chat, max, 4);
    request.around_seq = Some(history.message_two);
    request.thread = Some(history.thread_one);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_one, history.message_two]
    );

    // After, ascending, optionally bounded above.
    let mut request = history_window(chat, max, 2);
    request.after_seq = Some(history.message_one);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_two, history.message_three]
    );
    let mut request = history_window(chat, max, 10);
    request.after_seq = Some(history.message_one);
    request.before_seq = Some(history.message_four);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_two, history.message_three]
    );

    // Before: the newest rows ending at the cursor, ascending.
    let mut request = history_window(chat, max, 2);
    request.before_seq = Some(history.message_three);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_one, history.message_two]
    );
    // Neither cursor: the newest Messages, ascending.
    let request = history_window(chat, max, 2);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_four, history.message_five]
    );

    // The Run cutoff bounds every window shape.
    let mut request = history_window(chat, history.message_three, 10);
    request.after_seq = Some(history.message_one);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_two, history.message_three]
    );
    let mut request = history_window(chat, history.message_three, 4);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [
            history.message_one,
            history.message_two,
            history.message_three
        ]
    );
    // A cutoff before the centre reads the last Messages before it.
    let mut request = history_window(chat, history.message_one, 4);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(&fixture.store, request).await,
        [history.message_one]
    );
}

async fn unsynced_deployment_spend_tracks_only_unsynced_deployment_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let provider = Id::new();
    let now = Timestamp::now();
    let row = |id: Id, scope, cost, synced| crate::billing::UsageRecordRow {
        id,
        idempotency_key: format!("contract:{id}"),
        created_at: now.as_microseconds(),
        month_key: now.utc_month_key(),
        day_key: now.date(),
        acting_user_id: user,
        bot_id: None,
        bot_name: None,
        run_id: None,
        call_kind: neha::usage::UsageCallKind::Chat,
        provider_scope: scope,
        provider_id: provider,
        provider_name: "Hosted".to_owned(),
        model_name: "hosted-pro".to_owned(),
        usage: neha::usage::Usage {
            uncached_input: 1_000,
            output: 500,
            ..neha::usage::Usage::default()
        },
        cost_micro_usd: cost,
        cache_savings_micro_usd: 0,
        pricing_status: neha::usage::PricingStatus::Priced,
        deployment_synced: synced,
    };

    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .unwrap(),
        0
    );
    let dep_unsynced_1 = Id::new();
    let dep_unsynced_2 = Id::new();
    let dep_synced = Id::new();
    let space_unsynced = Id::new();
    let personal_unsynced = Id::new();
    for entry in [
        row(
            dep_unsynced_1,
            neha::usage::ProviderScope::Deployment,
            120_000,
            false,
        ),
        row(
            dep_unsynced_2,
            neha::usage::ProviderScope::Deployment,
            80_000,
            false,
        ),
        row(
            dep_synced,
            neha::usage::ProviderScope::Deployment,
            500_000,
            true,
        ),
        row(
            space_unsynced,
            neha::usage::ProviderScope::Space,
            300_000,
            false,
        ),
        row(
            personal_unsynced,
            neha::usage::ProviderScope::Personal,
            400_000,
            false,
        ),
    ] {
        fixture.store.record_usage(&entry).await.unwrap();
    }
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .unwrap(),
        200_000
    );

    fixture
        .store
        .mark_deployment_usage_synced(dep_unsynced_1)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .unwrap(),
        80_000
    );

    fixture
        .store
        .mark_deployment_usage_synced(dep_unsynced_2)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .unwrap(),
        0
    );
}

fn billing_row(
    user: Id,
    provider: Id,
    run: Option<Id>,
    scope: neha::usage::ProviderScope,
    cost: u64,
    pricing: neha::usage::PricingStatus,
    created_at: i64,
) -> crate::billing::UsageRecordRow {
    crate::billing::UsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("contract:billing:{}", Id::new()),
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
        acting_user_id: user,
        bot_id: None,
        bot_name: None,
        run_id: run,
        call_kind: neha::usage::UsageCallKind::Chat,
        provider_scope: scope,
        provider_id: provider,
        provider_name: "Provider".to_owned(),
        model_name: "model".to_owned(),
        usage: neha::usage::Usage {
            uncached_input: 100,
            output: 50,
            ..neha::usage::Usage::default()
        },
        cost_micro_usd: cost,
        cache_savings_micro_usd: cost / 10,
        pricing_status: pricing,
        deployment_synced: false,
    }
}

fn compute_billing_row(
    owner: Id,
    computer: Id,
    session: &str,
    scope: crate::billing::ComputeBillingScope,
    cost: u64,
    synced: bool,
    created_at: i64,
) -> crate::billing::ComputeUsageRecordRow {
    crate::billing::ComputeUsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("compute:contract:{session}:0"),
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
        owner_user_id: owner,
        computer_id: computer,
        computer_name: "Default Computer".to_owned(),
        is_default: true,
        session_id: session.to_owned(),
        slice_index: 0,
        duration_seconds: 60,
        billing_scope: scope,
        rate_micro_usd_per_hour: 60_000,
        cost_micro_usd: cost,
        deployment_synced: synced,
    }
}

/// The Hosted Compute ledger keeps its idempotency key, merges with Model
/// spend in the month and unsynced sums, and marks Deployment rows synced.
async fn compute_ledger_merges_monthly_and_unsynced_spend<F: ContractFixture>() {
    use crate::billing::ComputeBillingScope;

    let fixture = F::open().await;
    let user = Id::new();
    let other_user = Id::new();
    let provider = Id::new();
    let model_space = billing_row(
        user,
        provider,
        None,
        neha::usage::ProviderScope::Space,
        100,
        neha::usage::PricingStatus::Priced,
        1_800_000_000_000_000,
    );
    let model_deployment_unsynced = billing_row(
        user,
        provider,
        None,
        neha::usage::ProviderScope::Deployment,
        200,
        neha::usage::PricingStatus::Priced,
        1_800_000_001_000_000,
    );
    let compute_deployment_unsynced = compute_billing_row(
        user,
        Id::new(),
        "session-a",
        ComputeBillingScope::Deployment,
        50,
        false,
        1_800_000_002_000_000,
    );
    let compute_space = compute_billing_row(
        user,
        Id::new(),
        "session-b",
        ComputeBillingScope::Space,
        30,
        true,
        1_800_000_003_000_000,
    );
    let compute_other = compute_billing_row(
        other_user,
        Id::new(),
        "session-c",
        ComputeBillingScope::Deployment,
        40,
        true,
        1_800_000_004_000_000,
    );
    for row in [&model_space, &model_deployment_unsynced] {
        fixture.store.record_usage(row).await.unwrap();
    }
    for row in [&compute_deployment_unsynced, &compute_space, &compute_other] {
        fixture
            .store
            .record_compute_usage(row.clone())
            .await
            .unwrap();
    }
    // A repeated idempotency key is the same ledger row, not a second charge.
    fixture
        .store
        .record_compute_usage(compute_deployment_unsynced.clone())
        .await
        .unwrap();

    let all = fixture
        .store
        .compute_usage_records(None, None)
        .await
        .unwrap();
    assert_eq!(
        all.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![
            compute_deployment_unsynced.id,
            compute_space.id,
            compute_other.id
        ]
    );
    assert_eq!(
        fixture
            .store
            .compute_usage_records(None, Some(user))
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        fixture
            .store
            .compute_usage_records(Some(compute_space.created_at), None)
            .await
            .unwrap()
            .len(),
        2
    );

    // Model + Compute share the month and the Deployment reconciliation sum.
    assert_eq!(
        fixture
            .store
            .member_month_space_spend(user, "2026-12")
            .await
            .unwrap(),
        380
    );
    let by_member = fixture
        .store
        .all_members_month_space_spend("2026-12")
        .await
        .unwrap();
    assert_eq!(by_member.get(&user), Some(&380));
    assert_eq!(by_member.get(&other_user), Some(&40));
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .unwrap(),
        250
    );
    let unsynced_compute = fixture.store.unsynced_compute_usage().await.unwrap();
    assert_eq!(unsynced_compute.len(), 1);
    assert_eq!(
        unsynced_compute
            .iter()
            .map(|row| row.cost_micro_usd)
            .sum::<u64>(),
        50
    );

    fixture
        .store
        .mark_compute_usage_synced(compute_deployment_unsynced.id)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd()
            .await
            .unwrap(),
        200
    );
    assert!(
        fixture
            .store
            .unsynced_compute_usage()
            .await
            .unwrap()
            .is_empty()
    );

    // A legal hourly rate and a delayed slice exceed int32. A 32-bit column
    // would silently clamp the immutable row; the exact u64 must round-trip.
    let mut large = compute_billing_row(
        user,
        Id::new(),
        "session-large",
        ComputeBillingScope::Space,
        6_442_500_000,
        true,
        1_800_000_005_000_000,
    );
    large.slice_index = 3_000_000_000;
    large.duration_seconds = 7_731;
    large.rate_micro_usd_per_hour = 3_000_000_000;
    fixture
        .store
        .record_compute_usage(large.clone())
        .await
        .unwrap();
    let stored = fixture
        .store
        .compute_usage_records(None, Some(user))
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == large.id)
        .expect("the large Hosted Compute row");
    assert_eq!(stored.slice_index, 3_000_000_000);
    assert_eq!(stored.duration_seconds, 7_731);
    assert_eq!(stored.rate_micro_usd_per_hour, 3_000_000_000);
    assert_eq!(stored.cost_micro_usd, 6_442_500_000);
}

/// The immutable usage ledger, its aggregates, and the quota configuration are
/// byte-for-byte backend-neutral through the shared record contract.
async fn billing_ledger_aggregates_and_quota_configuration<F: ContractFixture>() {
    use crate::billing::{StoredMemberQuota, StoredQuotaPolicy};
    use neha::surface::MemberQuotaMode;
    use neha::usage::{PricingStatus, ProviderScope};

    let fixture = F::open().await;
    let user = Id::new();
    let other_user = Id::new();
    let provider = Id::new();
    let run_a = Id::new();
    let run_b = Id::new();
    let first = billing_row(
        user,
        provider,
        Some(run_a),
        ProviderScope::Space,
        100,
        PricingStatus::Priced,
        1_800_000_000_000_000,
    );
    let second = billing_row(
        user,
        provider,
        Some(run_a),
        ProviderScope::Deployment,
        250,
        PricingStatus::Unpriced,
        1_800_000_001_000_000,
    );
    let third = billing_row(
        other_user,
        provider,
        Some(run_b),
        ProviderScope::Personal,
        400,
        PricingStatus::Priced,
        1_800_000_002_000_000,
    );
    for row in [&first, &second, &third] {
        fixture.store.record_usage(row).await.unwrap();
    }
    // A repeated idempotency key is the same ledger row, not a second debit.
    fixture.store.record_usage(&second).await.unwrap();

    let all = fixture
        .store
        .usage_records(None, None, false)
        .await
        .unwrap();
    assert_eq!(
        all.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![first.id, second.id, third.id]
    );
    let space_provided = fixture
        .store
        .usage_records(Some(user), None, true)
        .await
        .unwrap();
    assert_eq!(space_provided.len(), 2, "personal rows are excluded");
    let since = fixture
        .store
        .usage_records(None, Some(third.created_at), false)
        .await
        .unwrap();
    assert_eq!(since.len(), 1);
    assert_eq!(since[0].id, third.id);

    assert_eq!(
        fixture
            .store
            .member_month_space_spend(user, "2026-12")
            .await
            .unwrap(),
        350
    );
    let by_member = fixture
        .store
        .all_members_month_space_spend("2026-12")
        .await
        .unwrap();
    assert_eq!(by_member.get(&user), Some(&350));
    assert_eq!(
        by_member.get(&other_user),
        None,
        "personal spend is not Member Space spend"
    );

    let costs = fixture
        .store
        .run_costs(&[run_a, run_b, Id::new()])
        .await
        .unwrap();
    let run_a_costs = costs.get(&run_a).expect("Run A costs");
    assert_eq!(run_a_costs.cost_micro_usd, 350);
    assert_eq!(run_a_costs.cache_savings_micro_usd, 35);
    assert_eq!(run_a_costs.unpriced_calls, 1);
    assert_eq!(
        run_a_costs.provider_scope,
        Some(ProviderScope::Deployment),
        "the ledger reports the lexicographically first scope"
    );
    assert_eq!(
        costs.get(&run_b).expect("Run B costs").provider_scope,
        Some(ProviderScope::Personal)
    );

    assert_eq!(
        fixture.store.quota_policy().await.unwrap(),
        StoredQuotaPolicy::default()
    );
    let policy = StoredQuotaPolicy {
        default_monthly_limit_micro_usd: Some(12_000_000),
        default_deployment_model: Some(Id::new()),
        updated_at: 1_800_000_003_000_000,
        updated_by: Some(user),
    };
    fixture.store.set_quota_policy(&policy).await.unwrap();
    assert_eq!(fixture.store.quota_policy().await.unwrap(), policy);

    let quota = StoredMemberQuota {
        user_id: other_user,
        mode: MemberQuotaMode::Custom,
        monthly_limit_micro_usd: Some(3_000_000),
        updated_at: 1_800_000_004_000_000,
        updated_by: user,
    };
    fixture.store.set_member_quota(&quota).await.unwrap();
    assert_eq!(fixture.store.member_quotas().await.unwrap(), vec![quota]);
    fixture.store.delete_member_quota(other_user).await.unwrap();
    assert!(fixture.store.member_quotas().await.unwrap().is_empty());
}

/// Every core `ReadRequest` variant the client path uses returns the rows the
/// append-only record describes, identically on SQLite and PostgreSQL.
async fn projection_reads_serve_the_recorded_corpus<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let message_one = Id::new();
    let message_two = Id::new();
    let file = Id::new();
    let task = Id::new();
    let run = Id::new();
    let page = Id::new();
    let computer = Id::new();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "reads:corpus",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Reads"}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "managed",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": group,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message_one, "chat": group, "text": "first"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": message_two,
                        "chat": group,
                        "text": "second",
                        "reply_to": message_one,
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": group,
                        "name": "report.csv",
                        "media_type": "text/csv",
                        "size": 7,
                        "sha256": sha,
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": message_one,
                        "owner": owner,
                        "tags": [],
                        "needs": [],
                        "state": "ready",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message_one,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": owner,
                        "bot": bot,
                        "source_chat": group,
                        "title": "Report",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 5,
                        "sha256": sha,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    fixture.store.rebuild_projections().await.unwrap();
    let reader = fixture.store.reader();

    let messages = reader
        .messages_after(group, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        vec![message_one, message_two]
    );
    assert_eq!(messages[1].reply_to, Some(message_one));

    let threads = reader.threads_for_group(group).await.unwrap();
    assert_eq!(
        threads
            .iter()
            .map(|thread| thread.thread.id)
            .collect::<Vec<_>>(),
        vec![message_one],
        "the reply folds into its anchor Message's Thread"
    );
    assert_eq!(threads[0].thread.reply_count, 1);

    let files = reader.files_after(group, Seq::ZERO).await.unwrap();
    assert_eq!(
        files.iter().map(|file| file.id).collect::<Vec<_>>(),
        vec![file]
    );
    assert_eq!(files[0].name, "report.csv");

    let tasks = reader.tasks_for_groups(&[group], false).await.unwrap();
    assert_eq!(
        tasks.iter().map(|task| task.task).collect::<Vec<_>>(),
        vec![task]
    );
    let ready = reader.tasks_for_groups(&[group], true).await.unwrap();
    assert_eq!(ready.len(), 1, "the ready Task remains readable");
    assert_eq!(reader.task_by_id(task).await.unwrap().unwrap().task, task);
    assert_eq!(
        reader
            .message_by_id(message_one)
            .await
            .unwrap()
            .unwrap()
            .text,
        "first"
    );
    let stored_run = reader
        .run_by_id(run)
        .await
        .unwrap()
        .expect("the finished Run");
    assert_eq!(stored_run.status, neha::record::RunStatus::Succeeded);
    assert_eq!(reader.file_by_id(file).await.unwrap().unwrap().id, file);
    let stored_page = reader.page_by_id(page).await.unwrap().expect("the Page");
    assert_eq!(stored_page.id, page);
    assert_eq!(stored_page.title, "Report");
    let library = reader.page_library(bot).await.unwrap();
    assert_eq!(
        library.pages.iter().map(|page| page.id).collect::<Vec<_>>(),
        vec![page]
    );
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
            async fn secrets_for_batches_duplicates_chunks_and_isolates_spaces() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::secrets_for_batches_duplicates_chunks_and_isolates_spaces::<$fixture>()
                    .await;
            }

            #[tokio::test]
            async fn secret_writes_commit_skip_replay_and_roll_back_atomically() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::secret_writes_commit_skip_replay_and_roll_back_atomically::<$fixture>()
                    .await;
            }

            #[tokio::test]
            async fn append_quota_policy_write_commits_skips_replay_and_rolls_back() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::append_quota_policy_write_commits_skips_replay_and_rolls_back::<$fixture>()
                    .await;
            }

            #[tokio::test]
            async fn command_quota_writes_commit_replay_conflict_and_roll_back() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::command_quota_writes_commit_replay_conflict_and_roll_back::<$fixture>()
                    .await;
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
            async fn channel_connections_round_trip_and_unique_user() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::channel_connections_round_trip_and_unique_user::<$fixture>().await;
            }

            #[tokio::test]
            async fn channel_connection_upsert_replaces_every_field() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::channel_connection_upsert_replaces_every_field::<$fixture>().await;
            }

            #[tokio::test]
            async fn channel_run_origin_is_idempotent_and_deleted_with_connection() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::channel_run_origin_is_idempotent_and_deleted_with_connection::<$fixture>()
                    .await;
            }

            #[tokio::test]
            async fn channel_connection_claim_respects_lease() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::channel_connection_claim_respects_lease::<$fixture>().await;
            }

            #[tokio::test]
            async fn channel_narrow_updates_respect_generation_and_track_inbound() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::channel_narrow_updates_respect_generation_and_track_inbound::<$fixture>()
                    .await;
            }

            #[tokio::test]
            async fn disable_channel_connections_for_user_returns_ids() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::disable_channel_connections_for_user_returns_ids::<$fixture>().await;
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
            async fn identity_accounts_tickets_tokens_and_pairing_contract() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::identity_accounts_tickets_tokens_and_pairing_contract::<$fixture>().await;
            }

            #[tokio::test]
            async fn history_search_holds_every_word_author_time_and_cursor() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::history_search_holds_every_word_author_time_and_cursor::<$fixture>().await;
            }

            #[tokio::test]
            async fn history_window_reads_around_after_before_and_the_cutoff() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::history_window_reads_around_after_before_and_the_cutoff::<$fixture>().await;
            }

            #[tokio::test]
            async fn history_search_matches_a_file_name_on_its_carrier() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::history_search_matches_a_file_name_on_its_carrier::<$fixture>().await;
            }

            #[tokio::test]
            async fn history_thread_activity_stops_at_the_cutoff() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::history_thread_activity_stops_at_the_cutoff::<$fixture>().await;
            }

            #[tokio::test]
            async fn unsynced_deployment_spend_tracks_only_unsynced_deployment_rows() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::unsynced_deployment_spend_tracks_only_unsynced_deployment_rows::<$fixture>()
                    .await;
            }

            #[tokio::test]
            async fn billing_ledger_aggregates_and_quota_configuration() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::billing_ledger_aggregates_and_quota_configuration::<$fixture>().await;
            }

            #[tokio::test]
            async fn compute_ledger_merges_monthly_and_unsynced_spend() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::compute_ledger_merges_monthly_and_unsynced_spend::<$fixture>().await;
            }

            #[tokio::test]
            async fn projection_reads_serve_the_recorded_corpus() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::projection_reads_serve_the_recorded_corpus::<$fixture>().await;
            }
        }
    };
}

contract_tests!(sqlite, sqlite_fixture::SqliteFixture);
#[cfg(feature = "postgres")]
contract_tests!(postgres, postgres_fixture::PostgresFixture);
