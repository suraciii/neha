//! Space-layer backend contract tests (`Identity`, `Secrets`, and reasoning capture).
//!
//! Pure Record/SQL storage contracts live in `neha-record-sql/src/store/contract.rs`.
//! This module retains only the cases that verify Space-layer `Identity`,
//! `Secrets`, and `reasoning_row` interactions across SQLite and PostgreSQL.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::role::Role;
use neha::time::Timestamp;
use serde_json::json;
use tempfile::TempDir;

use crate::identity::{
    Account, Identity, IdentityError, MAX_CODE_TRIES, MAX_DISPLAY_NAME_CHARS,
    MAX_LOCAL_TICKETS_PER_OWNER, MAX_PENDING_PER_SOURCE, PAIRING_TTL_SECS, PairingClaim,
    PairingState,
};
use crate::secrets::{Secrets, SecretsError};
use neha_record_sql::store::{AppendRequest, P2pPeer, P2pPeerKind, ReasoningWrite, Store};

#[cfg(feature = "postgres")]
mod postgres_fixture;
mod sqlite_fixture;

pub(super) struct ContractStores {
    pub(super) store: Arc<Store>,
    pub(super) identity: Arc<Identity>,
    _directory: TempDir,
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

async fn owner(identity: &Identity) -> (Account, String, Id) {
    let account = identity
        .create_delegated_account("neha-host", "test:owner", "Owner", neha::role::Role::Owner)
        .await
        .unwrap();
    (account, String::new(), Id::new())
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

async fn auxiliary_secrets_bind_space_and_row_names<F: ContractFixture>() {
    let fixture = F::open().await;
    let key = [42_u8; 32];
    let secrets = Secrets::with_key_for_test(
        fixture.store.backend(),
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
        other.store.backend(),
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
        .test_begin_pairing_from_at(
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
            .test_pairing_at(
                PAIRING_TTL_SECS * 1_000_000,
                &expired.device,
                "expired-poll"
            )
            .await
            .unwrap()
            .is_none()
    );
}

async fn paired_computers_answers_batch_finality_and_space<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let id = &first.identity;
    let (account, _token, _session) = owner(id).await;

    // A reserved credential is not usable yet, so its Computer is neither
    // paired nor unpaired; an absent Computer is known to be unpaired.
    let started = id
        .begin_pairing(
            "Laptop",
            "/workspace",
            "pair-state-token",
            "pair-state-poll",
        )
        .await
        .unwrap();
    let reserved = Id::new();
    let absent = Id::new();
    assert!(
        id.reserve_pairing(&started.code, account.id, reserved)
            .await
            .unwrap()
    );
    assert_eq!(
        id.paired_computers(&[reserved, absent]).await.unwrap(),
        HashMap::from([(absent, false)]),
        "a reserved credential stays unknown while an absent one is false"
    );

    // Finalizing makes it usable in one batch answer.
    assert!(id.finalize_pairing(account.id, reserved).await.unwrap());
    assert_eq!(
        id.paired_computers(&[reserved, absent]).await.unwrap(),
        HashMap::from([(reserved, true), (absent, false)])
    );

    // Another Space never reads this Space's credential: the same Computer id
    // is unpaired there.
    assert_eq!(
        second.identity.paired_computers(&[reserved]).await.unwrap(),
        HashMap::from([(reserved, false)])
    );

    // Revocation removes the credential and the batch says so.
    assert!(id.revoke_computer(reserved).await.unwrap());
    assert_eq!(
        id.paired_computers(&[reserved]).await.unwrap(),
        HashMap::from([(reserved, false)])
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

async fn invalidate_restored_credentials_clears_identity_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    fixture
        .identity
        .remember_local_ticket("restore-ticket", owner, Duration::from_secs(600))
        .await
        .unwrap();
    fixture
        .identity
        .record_computer_token(computer, "restore-comp-tok")
        .await
        .unwrap();
    let pairing = fixture
        .identity
        .begin_pairing("Box", "/ws", "restore-pair-tok", "restore-pair-poll")
        .await
        .unwrap();
    fixture
        .store
        .put_secret("worker:ephemeral".to_owned(), b"bye".to_vec())
        .await
        .unwrap();
    fixture
        .store
        .put_secret("provider:keep".to_owned(), b"stay".to_vec())
        .await
        .unwrap();
    fixture
        .store
        .upsert_p2p_peer(P2pPeer {
            peer_endpoint_id: "restore-peer".to_owned(),
            kind: P2pPeerKind::Client,
            owner_user_id: owner,
            session_id: Some(Id::new()),
            computer_id: Some(computer),
            device_name: "Restored Laptop".to_owned(),
            created_at: Timestamp::UNIX_EPOCH,
            revoked_at: None,
        })
        .await
        .unwrap();
    assert_eq!(fixture.store.p2p_peers().await.unwrap().len(), 1);

    fixture
        .store
        .invalidate_restored_credentials()
        .await
        .unwrap();

    assert_eq!(
        fixture
            .identity
            .claim_local_ticket("restore-ticket")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        fixture
            .identity
            .authenticate_computer("restore-comp-tok")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        fixture
            .identity
            .pairing_request(&pairing.code)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        fixture.store.secret("worker:ephemeral").await.unwrap(),
        None
    );
    assert_eq!(
        fixture
            .store
            .secret("provider:keep")
            .await
            .unwrap()
            .as_deref(),
        Some(&b"stay"[..])
    );
    assert!(
        fixture.store.p2p_peers().await.unwrap().is_empty(),
        "a restored Space invalidates every pre-restore P2P peer"
    );
}

macro_rules! contract_tests {
    ($module:ident, $fixture:ty) => {
        mod $module {
            use super::*;

            fn skip_reason() -> Option<&'static str> {
                <$fixture as ContractFixture>::skip_reason()
            }

            macro_rules! contract_case {
                ($name:ident) => {
                    #[tokio::test]
                    async fn $name() {
                        if let Some(reason) = skip_reason() {
                            eprintln!("skipping PostgreSQL contract: {reason}");
                            return;
                        }
                        super::$name::<$fixture>().await;
                    }
                };
            }

            contract_case!(reasoning_rows_normalize_nul_for_postgres_text);
            contract_case!(auxiliary_secrets_bind_space_and_row_names);
            contract_case!(pairing_publishes_only_a_final_token);
            contract_case!(paired_computers_answers_batch_finality_and_space);
            contract_case!(identity_accounts_tickets_tokens_and_pairing_contract);
            contract_case!(invalidate_restored_credentials_clears_identity_rows);
        }
    };
}

contract_tests!(sqlite, sqlite_fixture::SqliteFixture);
#[cfg(feature = "postgres")]
contract_tests!(postgres, postgres_fixture::PostgresFixture);
