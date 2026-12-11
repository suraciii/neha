//! Backend-neutral HostStore storage contracts (SQLite and PostgreSQL).

use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use tempfile::{TempDir, tempdir};

use crate::RegistrationMode;
use crate::store::{
    HostBackendInternal, HostDefaultModelUpdate, HostDeploymentConfig, HostModelRecord,
    HostProviderRecord,
};
use crate::{HostError, HostStore, SpaceLeave};

struct ContractStores {
    _directory: TempDir,
    host: Arc<HostStore>,
}

#[cfg(feature = "postgres")]
static PG_CONTRACT_LOCK: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(())));

trait ContractFixture {
    async fn open() -> ContractStores;

    fn skip_reason() -> Option<&'static str> {
        None
    }
}

struct SqliteFixture;

impl ContractFixture for SqliteFixture {
    async fn open() -> ContractStores {
        let directory = tempdir().unwrap();
        let host_backend: Arc<dyn HostBackendInternal> = Arc::new(
            crate::store::sqlite::SqliteHostStore::open(directory.path())
                .await
                .unwrap(),
        );
        let host = Arc::new(HostStore::from_backend(host_backend));
        ContractStores {
            _directory: directory,
            host,
        }
    }
}

#[cfg(feature = "postgres")]
struct PostgresFixture;

#[cfg(feature = "postgres")]
impl ContractFixture for PostgresFixture {
    fn skip_reason() -> Option<&'static str> {
        if neha_space::postgres::test_database_url().is_none() {
            Some("NEHA_TEST_DATABASE_URL is not set")
        } else {
            None
        }
    }

    async fn open() -> ContractStores {
        let url = neha_space::postgres::test_database_url().unwrap();
        let shared =
            std::env::var("NEHA_TEST_DATABASE_SHARED_SCHEMA").is_ok_and(|value| value == "1");
        let (pool, _schema) = if shared {
            let _open_lock = PG_CONTRACT_LOCK.lock().await;
            let (pool, _schema) = crate::postgres::test_pool_shared(&url).await.unwrap();
            for table in [
                "host_accounts",
                "host_sessions",
                "host_spaces",
                "sealed_addresses",
                "space_sessions",
                "handoffs",
                "operator_tokens",
                "account_invitations",
                "email_codes",
                "space_members",
                "space_invitations",
                "host_passkeys",
                "host_authenticators",
                "host_device_logins",
                "host_deployment_config",
                "host_providers",
                "host_models",
                "host_space_credits",
                "host_account_initial_credits",
                "host_space_credit_grants",
                "host_deployment_usage",
                "host_deployment_compute_usage",
            ] {
                neha_space::postgres::pg_query(&format!("DELETE FROM {table}"))
                    .execute(&*pool)
                    .await
                    .unwrap();
            }
            (pool, _schema)
        } else {
            crate::postgres::test_pool(&url).await.unwrap()
        };
        let directory = tempdir().unwrap();
        let host_backend: Arc<dyn HostBackendInternal> = Arc::new(
            crate::store::postgres::PostgresHostStore::open_postgres((*pool).clone())
                .await
                .unwrap(),
        );
        let host = Arc::new(HostStore::from_backend(host_backend));
        ContractStores {
            _directory: directory,
            host,
        }
    }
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
            1,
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
    let auth_time = Timestamp::now().as_microseconds();
    assert!(
        fixture
            .host
            .put_authenticator(owner.id, b"owner-pending-seed", auth_time)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .host
            .put_authenticator(member.id, b"member-confirmed-seed", auth_time)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .host
            .confirm_authenticator(member.id, b"member-confirmed-seed", 1, auth_time + 1)
            .await
            .unwrap()
    );
    let members = fixture.host.space_members(space.id).await.unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].account_id, owner.id);
    assert_eq!(members[0].is_operator, owner.is_operator);
    assert!(!members[0].has_authenticator);
    assert_eq!(members[1].account_id, member.id);
    assert_eq!(members[1].is_operator, member.is_operator);
    assert!(members[1].has_authenticator);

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
        fixture.host.space_member_accounts(space.id).await.unwrap(),
        vec![owner.id]
    );
    // Pre-key Space rows start with `subject IS NULL` and backfill lazily.
    let unbackfilled = fixture
        .host
        .unbackfilled_space_member_accounts(space.id)
        .await
        .unwrap();
    assert_eq!(unbackfilled.len(), 2);
    assert!(unbackfilled.contains(&owner.id));
    assert!(unbackfilled.contains(&member.id));
    assert!(
        fixture
            .host
            .spaces_with_unbackfilled_subjects()
            .await
            .unwrap()
            .contains(&space.id)
    );
    let subject_key = [42_u8; 32];
    fixture.host.set_subject_key(subject_key);
    let owner_subject = crate::store::pairwise_subject(&subject_key, space.id, owner.id);
    let member_subject = crate::store::pairwise_subject(&subject_key, space.id, member.id);
    assert_eq!(
        fixture
            .host
            .set_space_member_subjects(
                space.id,
                &[
                    (owner.id, owner_subject.clone()),
                    (member.id, member_subject.clone()),
                ],
            )
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        fixture
            .host
            .set_space_member_subjects(space.id, &[(owner.id, owner_subject.clone())])
            .await
            .unwrap(),
        0,
        "backfilling already-populated subjects must be an idempotent no-op"
    );
    assert!(
        fixture
            .host
            .unbackfilled_space_member_accounts(space.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .host
            .member_active_by_subject(space.id, &owner_subject)
            .await
            .unwrap(),
        Some(true)
    );
    assert_eq!(
        fixture
            .host
            .member_active_by_subject(space.id, &member_subject)
            .await
            .unwrap(),
        Some(false)
    );
    assert_eq!(
        fixture
            .host
            .member_active_by_subject(space.id, "missing-subject")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        fixture
            .host
            .account_by_space_subject(space.id, &owner_subject)
            .await
            .unwrap(),
        Some(owner.id)
    );
    assert_eq!(
        fixture
            .host
            .account_by_space_subject(space.id, &member_subject)
            .await
            .unwrap(),
        None
    );
    let batch = fixture
        .host
        .accounts_by_space_subjects(
            space.id,
            &[owner_subject.as_str(), member_subject.as_str(), "unknown"],
        )
        .await
        .unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(batch.get(&owner_subject), Some(&owner.id));
    assert_eq!(batch.get(&member_subject), Some(&member.id));
    assert!(
        fixture
            .host
            .accounts_by_space_subjects(space.id, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .host
            .spaces_by_subject(&owner_subject)
            .await
            .unwrap(),
        vec![(space.id, owner.id)]
    );
    assert!(
        fixture
            .host
            .spaces_by_subject(&member_subject)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .host
            .space_members(space.id)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.account_id == owner.id)
            .and_then(|row| row.subject),
        Some(owner_subject.clone())
    );
    let owner_session = fixture
        .host
        .create_session(owner.id, "web", "Browser", &[88; 32])
        .await
        .unwrap();
    let _space_token = fixture
        .host
        .issue_space_session(space.id, owner.id, owner_session.id)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .host
            .live_space_sessions_for_account(space.id, owner.id)
            .await
            .unwrap(),
        vec![owner_session.id]
    );
    assert!(
        fixture
            .host
            .live_space_sessions_for_account(space.id, member.id)
            .await
            .unwrap()
            .is_empty()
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

    let seq5 = Seq::from_i64(5).unwrap();
    let seq3 = Seq::from_i64(3).unwrap();
    let seq7 = Seq::from_i64(7).unwrap();
    fixture
        .host
        .apply_space_directory(space.id, owner.id, &[(owner.id, "owner")], None, Some(seq5))
        .await
        .unwrap();
    assert_eq!(
        fixture
            .host
            .space(space.id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(seq5)
    );
    // Watermark advances monotonically and never regresses.
    fixture
        .host
        .apply_space_directory(space.id, owner.id, &[(owner.id, "owner")], None, Some(seq3))
        .await
        .unwrap();
    assert_eq!(
        fixture
            .host
            .space(space.id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(seq5)
    );
    fixture
        .host
        .apply_space_directory(space.id, owner.id, &[(owner.id, "owner")], None, Some(seq7))
        .await
        .unwrap();
    assert_eq!(
        fixture
            .host
            .space(space.id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(seq7)
    );

    let now = Timestamp::now().as_microseconds();
    let deleted = fixture
        .host
        .delete_space(space.id, owner.id, "Quota", now)
        .await
        .unwrap();
    assert_eq!(deleted.status, "deleted");
    assert_eq!(deleted.directory_synced_seq, None);
    let restored = fixture.host.restore_deleted_space(space.id).await.unwrap();
    assert_eq!(restored.status, "active");
    assert_eq!(restored.directory_synced_seq, None);
    assert_eq!(fixture.host.active_owned(owner.id).await.unwrap(), 1);

    let retention = i64::try_from(crate::SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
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
    // Newly created membership rows automatically receive `subject` once key is configured.
    assert!(
        fixture
            .host
            .unbackfilled_space_member_accounts(transfer.id)
            .await
            .unwrap()
            .is_empty()
    );
    let transfer_member_subject =
        crate::store::pairwise_subject(&subject_key, transfer.id, member.id);
    assert_eq!(
        fixture
            .host
            .account_by_space_subject(transfer.id, &transfer_member_subject)
            .await
            .unwrap(),
        Some(member.id)
    );
    // Re-setting the subject key updates subsequent derived subjects rather than
    // silently keeping the first key (guards against OnceLock regression).
    let rotated_key = [99_u8; 32];
    fixture.host.set_subject_key(rotated_key);
    let rotated_space = fixture
        .host
        .reserve_space(Id::new(), "rotated-key", "Rotated", owner.id, 10, None)
        .await
        .unwrap();
    let rotated_owner_subject =
        crate::store::pairwise_subject(&rotated_key, rotated_space.id, owner.id);
    assert_eq!(
        fixture
            .host
            .account_by_space_subject(rotated_space.id, &rotated_owner_subject)
            .await
            .unwrap(),
        Some(owner.id)
    );
    fixture.host.forget_space(rotated_space.id).await.unwrap();
    fixture.host.set_subject_key(subject_key);
    fixture
        .host
        .apply_space_directory(
            transfer.id,
            member.id,
            &[(owner.id, "admin"), (member.id, "owner")],
            Some(member.id),
            Some(seq5),
        )
        .await
        .unwrap();
    let synced_transfer = fixture.host.space(transfer.id).await.unwrap().unwrap();
    assert_eq!(synced_transfer.owner_account_id, member.id);
    assert_eq!(synced_transfer.directory_synced_seq, Some(seq5));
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
    assert_eq!(
        fixture
            .host
            .operator_account()
            .await
            .unwrap()
            .map(|account| account.id),
        Some(member.id)
    );
    assert!(
        fixture
            .host
            .account_labels_by_ids(&[])
            .await
            .unwrap()
            .is_empty()
    );
    let labels = fixture
        .host
        .account_labels_by_ids(&[owner.id, member.id, owner.id])
        .await
        .unwrap();
    assert_eq!(labels.len(), 2);
    assert_eq!(
        labels.get(&owner.id).map(String::as_str),
        owner.email.as_deref()
    );
    assert_eq!(
        labels.get(&member.id).map(String::as_str),
        member.email.as_deref()
    );
    // Steady-state diff-sync with identical directory is a safe no-op.
    fixture
        .host
        .apply_space_directory(
            transfer.id,
            member.id,
            &[(owner.id, "admin"), (member.id, "owner")],
            Some(member.id),
            Some(seq5),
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
    // Locked sync-and-depart rejects removing the newly-synced Owner atomically.
    let transfer_lock = fixture.host.lock_space_transfer(transfer.id).await.unwrap();
    let dir_lock = fixture
        .host
        .upgrade_transfer_to_directory_lock(transfer_lock, transfer.id)
        .await
        .unwrap();
    let outcome = fixture
        .host
        .sync_and_depart_space_member_locked(
            dir_lock,
            transfer.id,
            member.id,
            &[(owner.id, "admin"), (member.id, "owner")],
            Some(member.id),
            Some(seq7),
            Some(owner.id),
            member.id,
            false,
        )
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        crate::store::DepartLockedOutcome::TargetIsOwner
    ));
    assert_eq!(
        fixture
            .host
            .space(transfer.id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq,
        Some(seq7)
    );
    assert!(
        fixture
            .host
            .space_member_active(transfer.id, member.id)
            .await
            .unwrap()
    );
    let requested = Id::from_deterministic(0, &[b"contract-request".as_slice()]);
    let (first_token, first) = fixture
        .host
        .create_space_invitation_idempotent(
            member.id,
            transfer.id,
            Duration::from_secs(60),
            Some("retry"),
            1,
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
            1,
            Some(requested),
            &[9; 32],
        )
        .await
        .unwrap();
    assert!(first_token.is_some());
    assert_eq!(second_token, None);
    assert_eq!(first.id, requested);
    assert_eq!(first.id, second.id);

    // Admission policy persistence, open account creation, email verification, and reusable Space invitations.
    let mut cfg = fixture.host.deployment_config().await.unwrap();
    cfg.registration_mode = Some(crate::RegistrationMode::Open);
    cfg.default_space_quota = Some(2);
    fixture.host.set_deployment_config(&cfg).await.unwrap();
    let updated_cfg = fixture.host.deployment_config().await.unwrap();
    assert_eq!(
        updated_cfg.registration_mode,
        Some(crate::RegistrationMode::Open)
    );
    assert_eq!(updated_cfg.default_space_quota, Some(2));

    let (open_a, _sess_a) = fixture
        .host
        .create_open_account(
            Some("open-a@example.com"),
            None,
            "Open A",
            "",
            2,
            true,
            &[211; 32],
            "browser",
            "Chrome",
            None,
        )
        .await
        .unwrap();
    assert!(open_a.email_verified);
    assert_eq!(open_a.space_quota, 2);

    let (open_b, _sess_b) = fixture
        .host
        .create_open_account(
            Some("open-b@example.com"),
            None,
            "Open B",
            "hashed",
            1,
            false,
            &[212; 32],
            "browser",
            "Safari",
            None,
        )
        .await
        .unwrap();
    assert!(!open_b.email_verified);
    fixture.host.mark_email_verified(open_b.id).await.unwrap();
    assert!(
        fixture
            .host
            .account(open_b.id)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );

    let (reusable_token, reusable) = fixture
        .host
        .create_space_invitation(
            member.id,
            transfer.id,
            Duration::from_secs(60),
            Some("cohort"),
            2,
        )
        .await
        .unwrap();
    assert_eq!(reusable.max_uses, 2);
    assert_eq!(reusable.use_count, 0);

    let (after_one, joined_a) = fixture
        .host
        .accept_space_invitation(&reusable_token, open_a.id)
        .await
        .unwrap();
    assert!(joined_a);
    assert_eq!(after_one.use_count, 1);
    assert!(after_one.used_at.is_none());

    // Re-accepting by an existing member does not increment use_count.
    let (after_repeat, joined_repeat) = fixture
        .host
        .accept_space_invitation(&reusable_token, open_a.id)
        .await
        .unwrap();
    assert!(!joined_repeat);
    assert_eq!(after_repeat.use_count, 1);

    let (after_two, joined_b) = fixture
        .host
        .accept_space_invitation(&reusable_token, open_b.id)
        .await
        .unwrap();
    assert!(joined_b);
    assert_eq!(after_two.use_count, 2);
    assert!(after_two.used_at.is_some());

    let (open_c, _sess_c) = fixture
        .host
        .create_open_account(
            Some("open-c@example.com"),
            None,
            "Open C",
            "",
            0,
            true,
            &[213; 32],
            "browser",
            "Firefox",
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        fixture
            .host
            .accept_space_invitation(&reusable_token, open_c.id)
            .await,
        Err(HostError::Invitation(_))
    ));
    assert!(
        fixture
            .host
            .add_space_member(transfer.id, open_c.id)
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .host
            .add_space_member(transfer.id, open_c.id)
            .await
            .unwrap()
    );
}

async fn host_provider_and_model_default_updates_are_atomic_and_preserve_config<
    F: ContractFixture,
>() {
    let fixture = F::open().await;
    let make_provider = |name: &str, at: i64| HostProviderRecord {
        id: Id::new(),
        name: name.to_owned(),
        protocol: "openai_compatible".to_owned(),
        base_url: format!("https://{name}.example/v1"),
        vendor: Some(name.to_owned()),
        sealed_api_key: vec![1, 2, 3, 4],
        enabled: true,
        created_at: at,
        updated_at: at,
    };
    let make_model = |provider_id: Id, name: &str, at: i64| HostModelRecord {
        id: Id::new(),
        provider_id,
        name: name.to_owned(),
        display_name: Some(name.to_owned()),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: true,
        tools: true,
        thinking: None,
        pricing: None,
        published: true,
        created_at: at,
        updated_at: at,
    };
    let assert_sibling_config = |config: &HostDeploymentConfig| {
        assert!(config.managed_models_paused);
        assert_eq!(config.hosted_compute_rate_micro_usd_per_hour, 0);
        assert!(!config.hosted_compute_paused);
        assert_eq!(config.default_initial_credit_micro_usd, 5_000_000);
        assert_eq!(config.registration_mode, Some(RegistrationMode::Open));
        assert_eq!(config.default_space_quota, Some(2));
    };

    // 1. Seed host_deployment_config with non-default sibling columns and no default model.
    let seeded = HostDeploymentConfig {
        managed_models_paused: true,
        hosted_compute_rate_micro_usd_per_hour: 0,
        hosted_compute_rate_configured: false,
        hosted_compute_paused: false,
        default_initial_credit_micro_usd: 5_000_000,
        default_model_id: None,
        registration_mode: Some(RegistrationMode::Open),
        default_space_quota: Some(2),
        updated_at: 100,
    };
    fixture.host.set_deployment_config(&seeded).await.unwrap();

    // 2. First Provider adopts default_model_id atomically and preserves sibling columns.
    let provider1 = make_provider("first", 200);
    let mut model_a = make_model(provider1.id, "model-a", 200);
    let adopted = fixture
        .host
        .insert_host_provider_with_models(
            &provider1,
            std::slice::from_ref(&model_a),
            Some(model_a.id),
        )
        .await
        .unwrap();
    assert_eq!(adopted, Some(model_a.id));
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, Some(model_a.id));
    assert_eq!(config.updated_at, 200);
    assert_sibling_config(&config);

    // 3. Second Provider must not overwrite the existing default_model_id or updated_at.
    let provider2 = make_provider("second", 300);
    let mut model_b = make_model(provider2.id, "model-b", 300);
    let kept = fixture
        .host
        .insert_host_provider_with_models(
            &provider2,
            std::slice::from_ref(&model_b),
            Some(model_b.id),
        )
        .await
        .unwrap();
    assert_eq!(kept, Some(model_a.id));
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, Some(model_a.id));
    assert_eq!(config.updated_at, 200);
    assert_sibling_config(&config);

    // 4a. update_host_model with Set switches default_model_id and preserves sibling columns.
    model_b.display_name = Some("Model B Default".to_owned());
    model_b.updated_at = 400;
    assert!(
        fixture
            .host
            .update_host_model(&model_b, HostDefaultModelUpdate::Set(model_b.id))
            .await
            .unwrap()
    );
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, Some(model_b.id));
    assert_eq!(config.updated_at, 400);
    assert_sibling_config(&config);
    assert_eq!(
        fixture
            .host
            .host_model(model_b.id)
            .await
            .unwrap()
            .unwrap()
            .display_name
            .as_deref(),
        Some("Model B Default")
    );

    // 4b. update_host_model with Keep leaves default_model_id and config.updated_at untouched.
    model_b.display_name = Some("Model B Kept".to_owned());
    model_b.updated_at = 500;
    assert!(
        fixture
            .host
            .update_host_model(&model_b, HostDefaultModelUpdate::Keep)
            .await
            .unwrap()
    );
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, Some(model_b.id));
    assert_eq!(config.updated_at, 400);
    assert_sibling_config(&config);

    // 4c. ClearIf for a non-default model leaves the current default untouched.
    model_a.updated_at = 600;
    assert!(
        fixture
            .host
            .update_host_model(&model_a, HostDefaultModelUpdate::ClearIf(model_a.id))
            .await
            .unwrap()
    );
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, Some(model_b.id));
    assert_eq!(config.updated_at, 400);
    assert_sibling_config(&config);

    // 4d. ClearIf for the current default clears default_model_id to None.
    model_b.published = false;
    model_b.updated_at = 700;
    assert!(
        fixture
            .host
            .update_host_model(&model_b, HostDefaultModelUpdate::ClearIf(model_b.id))
            .await
            .unwrap()
    );
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, None);
    assert_eq!(config.updated_at, 700);
    assert_sibling_config(&config);

    // 4e. Updating a nonexistent model ID leaves host_deployment_config untouched.
    let missing = make_model(provider2.id, "ghost", 800);
    assert!(
        !fixture
            .host
            .update_host_model(&missing, HostDefaultModelUpdate::Set(missing.id))
            .await
            .unwrap()
    );
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, None);
    assert_eq!(config.updated_at, 700);
    assert_sibling_config(&config);

    // 5. Duplicate (provider_id, name) model rolls back provider, models, and default adoption.
    let provider3 = make_provider("broken", 900);
    let dup_first = make_model(provider3.id, "dup-model", 900);
    let dup_second = make_model(provider3.id, "dup-model", 900);
    assert!(
        fixture
            .host
            .insert_host_provider_with_models(
                &provider3,
                &[dup_first.clone(), dup_second],
                Some(dup_first.id),
            )
            .await
            .is_err(),
        "duplicate (provider_id, name) must fail and roll back the transaction"
    );
    assert!(
        fixture
            .host
            .host_provider(provider3.id)
            .await
            .unwrap()
            .is_none(),
        "rolled-back provider must not persist"
    );
    assert!(
        fixture
            .host
            .list_host_models(Some(provider3.id))
            .await
            .unwrap()
            .is_empty(),
        "rolled-back models must not persist"
    );
    let config = fixture.host.deployment_config().await.unwrap();
    assert_eq!(config.default_model_id, None);
    assert_eq!(config.updated_at, 700);
    assert_sibling_config(&config);
}

macro_rules! host_storage_contract_tests {
    ($name:ident, $fixture:ty) => {
        mod $name {
            use super::ContractFixture as _;

            fn skip_reason() -> Option<&'static str> {
                <$fixture>::skip_reason()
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

            #[tokio::test]
            async fn host_provider_and_model_default_updates_are_atomic_and_preserve_config() {
                if let Some(reason) = skip_reason() {
                    eprintln!("skipping PostgreSQL contract: {reason}");
                    return;
                }
                super::host_provider_and_model_default_updates_are_atomic_and_preserve_config::<
                    $fixture,
                >()
                .await;
            }
        }
    };
}

host_storage_contract_tests!(sqlite, super::SqliteFixture);

#[cfg(feature = "postgres")]
host_storage_contract_tests!(postgres, super::PostgresFixture);
