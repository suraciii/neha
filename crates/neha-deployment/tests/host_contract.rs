//! Backend-neutral HostStore storage contracts (SQLite and PostgreSQL).

use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use tempfile::{TempDir, tempdir};

use neha_host::store::{
    HostDefaultModelUpdate, HostDeploymentConfig, HostDeploymentConfigExt as _, HostModelRecord,
    HostProviderRecord, SpaceInvitationKind, SpaceInvitationStatus, email_change_code_purpose,
    hash_token, reset_code_purpose, space_invitation_code_purpose, valid_compute_pool,
};
use neha_host::test_support::security_tests;
use neha_host::{HostError, HostStore, RegistrationMode, SpaceLeave, SpaceStatus};

struct ContractStores {
    host: Arc<HostStore>,
    #[cfg(feature = "postgres")]
    postgres: Option<PostgresCleanup>,
    _directory: TempDir,
}

#[cfg(feature = "postgres")]
struct PostgresCleanup {
    url: String,
    schema: String,
    pool: Arc<sqlx::PgPool>,
    drop_schema: bool,
}

impl ContractStores {
    async fn finish(self) {
        #[cfg(feature = "postgres")]
        let cleanup = self.postgres;
        drop(self.host);
        drop(self._directory);
        #[cfg(feature = "postgres")]
        if let Some(cleanup) = cleanup {
            cleanup.pool.close().await;
            if cleanup.drop_schema {
                neha_record_sql::postgres::drop_test_schema(&cleanup.url, &cleanup.schema)
                    .await
                    .unwrap();
            }
        }
    }
}

fn unique_suffix() -> String {
    let id = Id::new().to_string();
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    // UUID v7 starts with the timestamp; the trailing digits carry the random bits.
    hex[hex.len() - 12..].to_owned()
}

fn unique_email(prefix: &str) -> String {
    format!("{prefix}-{}@example.com", unique_suffix())
}

fn unique_username(prefix: &str) -> String {
    format!("{prefix}-{}", unique_suffix())
}

fn unique_address(prefix: &str) -> String {
    format!("{prefix}-{}", unique_suffix())
}

fn unique_token() -> [u8; 32] {
    let first = Id::new();
    let second = Id::new();
    let mut token = [0_u8; 32];
    token[..16].copy_from_slice(first.as_uuid().as_bytes());
    token[16..].copy_from_slice(second.as_uuid().as_bytes());
    token
}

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
        let host = Arc::new(HostStore::open(directory.path()).await.unwrap());
        ContractStores {
            _directory: directory,
            host,
            #[cfg(feature = "postgres")]
            postgres: None,
        }
    }
}

#[cfg(feature = "postgres")]
struct PostgresFixture;

#[cfg(feature = "postgres")]
struct PostgresIsolatedFixture;

#[cfg(feature = "postgres")]
fn postgres_skip_reason() -> Option<&'static str> {
    if neha_sql::postgres::test_database_url().is_none() {
        Some("NEHA_TEST_DATABASE_URL is not set")
    } else {
        None
    }
}

#[cfg(feature = "postgres")]
async fn open_postgres_contract(isolated: bool) -> ContractStores {
    let url = neha_sql::postgres::test_database_url().unwrap();
    let (pool, schema) = if isolated {
        neha_deployment::test_support::postgres::test_pool(&url)
            .await
            .unwrap()
    } else {
        neha_deployment::test_support::postgres::test_pool_shared_host(&url)
            .await
            .unwrap()
    };
    let directory = tempdir().unwrap();
    let host = Arc::new(HostStore::open_postgres((*pool).clone()).await.unwrap());
    ContractStores {
        _directory: directory,
        host,
        postgres: Some(PostgresCleanup {
            url,
            schema,
            pool: Arc::clone(&pool),
            drop_schema: isolated,
        }),
    }
}

#[cfg(feature = "postgres")]
impl ContractFixture for PostgresFixture {
    fn skip_reason() -> Option<&'static str> {
        postgres_skip_reason()
    }

    async fn open() -> ContractStores {
        open_postgres_contract(false).await
    }
}

#[cfg(feature = "postgres")]
impl ContractFixture for PostgresIsolatedFixture {
    fn skip_reason() -> Option<&'static str> {
        postgres_skip_reason()
    }

    async fn open() -> ContractStores {
        open_postgres_contract(true).await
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
            None,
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
            None,
            None,
            &[9; 32],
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
    let owner_subject = neha_host::store::pairwise_subject(&subject_key, space.id, owner.id);
    let member_subject = neha_host::store::pairwise_subject(&subject_key, space.id, member.id);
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
    assert_eq!(deleted.status, SpaceStatus::Deleted);
    assert_eq!(deleted.directory_synced_seq, None);
    let restored = fixture.host.restore_deleted_space(space.id).await.unwrap();
    assert_eq!(restored.status, SpaceStatus::Active);
    assert_eq!(restored.directory_synced_seq, None);
    assert_eq!(fixture.host.active_owned(owner.id).await.unwrap(), 1);

    let retention = i64::try_from(neha_host::SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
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
        neha_host::store::pairwise_subject(&subject_key, transfer.id, member.id);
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
        neha_host::store::pairwise_subject(&rotated_key, rotated_space.id, owner.id);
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
        neha_host::store::DepartLockedOutcome::TargetIsOwner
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
            None,
            None,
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
            None,
            None,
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
    cfg.registration_mode = Some(RegistrationMode::Open);
    cfg.default_space_quota = Some(2);
    fixture.host.set_deployment_config(&cfg).await.unwrap();
    let updated_cfg = fixture.host.deployment_config().await.unwrap();
    assert_eq!(updated_cfg.registration_mode, Some(RegistrationMode::Open));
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
            None,
            None,
            &[9; 32],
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
    fixture.finish().await;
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
        assert_eq!(config.catalog_credits_per_usd, 720);
        assert!(config.catalog_credits_per_usd_configured);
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
        catalog_credits_per_usd: 720,
        catalog_credits_per_usd_configured: true,
        default_model_id: None,
        registration_mode: Some(RegistrationMode::Open),
        default_space_quota: Some(2),
        web_search: None,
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

    // 4f. update_host_provider updates label, base_url, sealed key, enabled, and updated_at.
    let mut edited_provider = provider2.clone();
    edited_provider.name = "second-renamed".to_owned();
    edited_provider.base_url = "https://renamed.example.com/v1".to_owned();
    edited_provider.sealed_api_key = b"rotated-sealed-key".to_vec();
    edited_provider.enabled = false;
    edited_provider.updated_at = 850;
    assert!(
        fixture
            .host
            .update_host_provider(&edited_provider)
            .await
            .unwrap()
    );
    let loaded_provider = fixture
        .host
        .host_provider(provider2.id)
        .await
        .unwrap()
        .expect("updated provider exists");
    assert_eq!(loaded_provider.name, "second-renamed");
    assert_eq!(loaded_provider.base_url, "https://renamed.example.com/v1");
    assert_eq!(loaded_provider.sealed_api_key, b"rotated-sealed-key");
    assert!(!loaded_provider.enabled);
    assert_eq!(loaded_provider.updated_at, 850);
    let missing_provider = make_provider("ghost-provider", 860);
    assert!(
        !fixture
            .host
            .update_host_provider(&missing_provider)
            .await
            .unwrap()
    );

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
    fixture.finish().await;
}

async fn security_passkey_authenticator_and_device_login_contract<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    security_tests::passkey_contract(host).await;
    security_tests::space_session_full_contract(host).await;
    security_tests::expired_session_cleanup_contract(host).await;
    security_tests::push_relay_contract(host).await;
    security_tests::authenticator_contract(host).await;
    security_tests::device_login_contract(host).await;

    // confirmed_authenticators lists only confirmed Authenticator seeds.
    let pending_auth = host
        .create_local_account(
            &unique_username("pending-auth"),
            "Pending Auth",
            "hash",
            false,
            1,
        )
        .await
        .unwrap();
    let confirmed_auth = host
        .create_local_account(
            &unique_username("confirmed-auth"),
            "Confirmed Auth",
            "hash",
            false,
            1,
        )
        .await
        .unwrap();
    host.put_authenticator(pending_auth.id, b"pending-seed", 1)
        .await
        .unwrap();
    host.put_authenticator(confirmed_auth.id, b"confirmed-seed", 1)
        .await
        .unwrap();
    assert!(
        host.confirm_authenticator(confirmed_auth.id, b"confirmed-seed", 20, 2)
            .await
            .unwrap()
    );
    let confirmed = host.confirmed_authenticators().await.unwrap();
    assert!(confirmed.contains(&confirmed_auth.id));
    assert!(!confirmed.contains(&pending_auth.id));
    assert!(
        host.remove_authenticator(confirmed_auth.id, None, None)
            .await
            .unwrap()
    );
    assert!(
        !host
            .confirmed_authenticators()
            .await
            .unwrap()
            .contains(&confirmed_auth.id)
    );

    // device_approval returns only an unexpired approval bound to the matching Account.
    let approver = host
        .create_local_account(&unique_username("approver"), "Approver", "hash", false, 1)
        .await
        .unwrap();
    let other = host
        .create_local_account(
            &unique_username("other-approver"),
            "Other",
            "hash",
            false,
            1,
        )
        .await
        .unwrap();
    let now = Timestamp::now().as_microseconds();
    let aprover_device_token = unique_token();
    let started = host
        .begin_device_login(
            now,
            "Laptop",
            &aprover_device_token,
            &hash_token(&format!("poll-30-{}", unique_suffix())),
        )
        .await
        .unwrap();
    assert!(
        host.device_approval(&started.code, approver.id, now)
            .await
            .unwrap()
            .is_none()
    );
    let approved = host
        .approve_device_login(&started.code, approver.id, now)
        .await
        .unwrap()
        .unwrap();
    assert!(!approved.already_bound);
    let found = host
        .device_approval(&started.code, approver.id, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.account.id, approver.id);
    assert!(found.already_bound);
    assert!(
        host.device_approval(&started.code, other.id, now)
            .await
            .unwrap()
            .is_none()
    );
    let expired_at = now + 15 * 60 * 1_000_000;
    assert!(
        host.device_approval(&started.code, approver.id, expired_at)
            .await
            .unwrap()
            .is_none()
    );

    // Disabled Accounts are refused on both passkey sign-in and device-login approval.
    let disabled = host
        .create_local_account(
            &unique_username("disabled-sec"),
            "Disabled",
            "hash",
            false,
            1,
        )
        .await
        .unwrap();
    let session = host
        .create_session(disabled.id, "browser", "Web", &unique_token())
        .await
        .unwrap();
    let disabled_credential = format!("disabled-cred-{}", unique_suffix()).into_bytes();
    host.add_passkey(disabled.id, session.id, &disabled_credential, "{}", None)
        .await
        .unwrap();
    let disabled_device_token = unique_token();
    let device = host
        .begin_device_login(now, "CLI", &disabled_device_token, &unique_token())
        .await
        .unwrap();
    let disabled_sign_in_token = unique_token();
    host.disable_account(disabled.id).await.unwrap();
    assert!(matches!(
        host.finish_passkey_sign_in(
            disabled.id,
            &disabled_credential,
            "browser",
            "Web",
            &disabled_sign_in_token,
            Box::new(|_| Ok(None)),
        )
        .await,
        Err(HostError::AccountDisabled)
    ));
    assert!(matches!(
        host.approve_device_login(&device.code, disabled.id, now)
            .await,
        Err(HostError::AccountDisabled)
    ));
    assert!(
        host.authenticate(&disabled_device_token)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        host.authenticate(&disabled_sign_in_token)
            .await
            .unwrap()
            .is_none()
    );

    // Identity link/unlink guard counts only sign-in methods the deployment offers.
    let guarded_email = unique_email("guard");
    let guarded_subject = format!("guard-subject-{}", unique_suffix());
    let guarded = host
        .create_account(&guarded_email, "Guard", "a-hash", false, 1)
        .await
        .unwrap();
    let linked = host
        .link_identity(
            guarded.id,
            "corp",
            &guarded_subject,
            Some(&guarded_email),
            false,
        )
        .await
        .unwrap();
    assert!(linked.verified_account.is_none());
    assert!(
        !host
            .account(guarded.id)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );
    let link = host.identities(guarded.id).await.unwrap()[0].id;
    assert!(matches!(
        host.unlink_identity(guarded.id, link, false, false, &["corp"])
            .await,
        Err(HostError::LastSignInMethod)
    ));
    assert!(matches!(
        host.unlink_identity(guarded.id, link, false, false, &[])
            .await,
        Err(HostError::LastSignInMethod)
    ));
    assert!(matches!(
        host.unlink_identity(other.id, link, true, false, &["corp"])
            .await,
        Err(HostError::IdentityMissing)
    ));
    assert_eq!(host.identities(guarded.id).await.unwrap().len(), 1);
    let second_link = host
        .link_identity(
            guarded.id,
            "ghost",
            &format!("guard-ghost-{}", unique_suffix()),
            None,
            true,
        )
        .await
        .unwrap();
    assert!(second_link.verified_account.is_none());
    assert!(matches!(
        host.unlink_identity(guarded.id, link, false, false, &["corp"])
            .await,
        Err(HostError::LastSignInMethod)
    ));
    host.unlink_identity(guarded.id, link, false, false, &["corp", "ghost"])
        .await
        .unwrap();
    let ghost = host.identities(guarded.id).await.unwrap()[0].id;
    host.unlink_identity(guarded.id, ghost, true, false, &[])
        .await
        .unwrap();
    assert!(host.identities(guarded.id).await.unwrap().is_empty());

    // Linking a verified matching email atomically flips email_verified once.
    let verified_link = host
        .link_identity(
            guarded.id,
            "corp",
            &format!("guard-verify-{}", unique_suffix()),
            Some(&guarded_email),
            true,
        )
        .await
        .unwrap();
    assert!(
        verified_link
            .verified_account
            .as_ref()
            .is_some_and(|account| account.email_verified)
    );
    assert!(
        host.account(guarded.id)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );
    let repeat_link = host
        .link_identity(
            guarded.id,
            "other-idp",
            &format!("guard-repeat-{}", unique_suffix()),
            Some(&guarded_email),
            true,
        )
        .await
        .unwrap();
    assert!(repeat_link.verified_account.is_none());
    fixture.finish().await;
}

async fn compute_and_deployment_billing_contract<F: ContractFixture>() {
    use neha::seam::{ComputeUsageDebit, DeploymentUsageDebit};

    let fixture = F::open().await;
    let host = &fixture.host;

    // A fresh unconfigured deployment config row follows the deployment rate default.
    host.set_deployment_config(&HostDeploymentConfig {
        updated_at: 1,
        ..HostDeploymentConfig::default()
    })
    .await
    .unwrap();
    let fresh = host.deployment_config().await.unwrap();
    assert!(!fresh.hosted_compute_rate_configured);
    assert_eq!(
        fresh
            .with_rate_default(Some("0.065"))
            .hosted_compute_rate_micro_usd_per_hour,
        65_000
    );

    security_tests::compute_billing_contract(host).await;

    // A $0 compute slice never fabricates a credit row, while a later paid slice opens it.
    let zero_account = Id::new();
    let zero_space = Id::new();
    assert!(host.account_credit(zero_account).await.unwrap().is_none());
    let zero_debit = |session: &str, cost_micro_usd: u64| ComputeUsageDebit {
        idempotency_key: format!("compute:{zero_space}:{session}:0"),
        space_id: zero_space,
        subject: None,
        computer_id: Id::new(),
        session_id: session.to_owned(),
        slice_index: 0,
        duration_seconds: 60,
        rate_micro_usd_per_hour: 0,
        cost_micro_usd,
        created_at: 10,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
    };
    let free = host
        .record_host_compute_usage(&zero_debit("free", 0), Some(zero_account))
        .await
        .unwrap();
    assert_eq!(free.spent_micro_usd, 0);
    assert_eq!(free.compute_spent_micro_usd, 0);
    assert!(host.account_credit(zero_account).await.unwrap().is_none());
    host.record_host_compute_usage(&zero_debit("paid", 1_000), Some(zero_account))
        .await
        .unwrap();
    let opened = host.account_credit(zero_account).await.unwrap().unwrap();
    assert_eq!(opened.spent_micro_usd, 1_000);
    assert_eq!(opened.compute_spent_micro_usd, 1_000);

    // Host providers & models listing and cascading deletion (including default model clearing).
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
    let provider1 = make_provider("alpha", 100);
    let model1 = make_model(provider1.id, "alpha-1", 100);
    let provider2 = make_provider("beta", 200);
    let model2 = make_model(provider2.id, "beta-1", 200);
    assert_eq!(
        host.insert_host_provider_with_models(
            &provider1,
            std::slice::from_ref(&model1),
            Some(model1.id),
        )
        .await
        .unwrap(),
        Some(model1.id)
    );
    assert_eq!(
        host.insert_host_provider_with_models(
            &provider2,
            std::slice::from_ref(&model2),
            Some(model2.id),
        )
        .await
        .unwrap(),
        Some(model1.id)
    );
    let providers = host.list_host_providers().await.unwrap();
    assert_eq!(
        providers.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![provider1.id, provider2.id]
    );
    assert!(host.delete_host_provider(provider1.id).await.unwrap());
    assert!(!host.delete_host_provider(provider1.id).await.unwrap());
    assert_eq!(
        host.list_host_providers()
            .await
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        vec![provider2.id]
    );
    assert!(
        host.list_host_models(Some(provider1.id))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        host.deployment_config().await.unwrap().default_model_id,
        None,
        "deleting the default model's provider must clear default_model_id"
    );

    // One-time initial credit per Account, credit listing, and grant audit ledger.
    let account_id = Id::new();
    let other_account_id = Id::new();
    let admin_id = Id::new();
    let space_a = Id::new();
    let space_b = Id::new();
    assert!(
        !host.grant_initial_credit_once(account_id).await.unwrap(),
        "zero default initial credit grants nothing"
    );
    let mut cfg = host.deployment_config().await.unwrap();
    cfg.default_initial_credit_micro_usd = 2_500_000;
    cfg.updated_at = 300;
    host.set_deployment_config(&cfg).await.unwrap();
    assert!(host.grant_initial_credit_once(account_id).await.unwrap());
    assert!(
        !host.grant_initial_credit_once(account_id).await.unwrap(),
        "one Account receives initial credit at most once"
    );
    assert!(
        host.account_credit(other_account_id)
            .await
            .unwrap()
            .is_none()
    );
    host.grant_account_credit(account_id, 1_000_000, Some("top-up"), admin_id)
        .await
        .unwrap();
    host.revoke_account_credit(account_id, 500_000, Some("adjust"), admin_id)
        .await
        .unwrap();
    assert!(matches!(
        host.revoke_account_credit(account_id, 10_000_000, None, admin_id)
            .await,
        Err(HostError::InsufficientCredit)
    ));
    let credits = host.list_account_credits().await.unwrap();
    let credit_a = credits
        .iter()
        .find(|row| row.account_id == account_id)
        .expect("account_id in list_account_credits");
    assert_eq!(credit_a.granted_micro_usd, 3_000_000);
    assert_eq!(credit_a.spent_micro_usd, 0);

    let grants = host.list_account_credit_grants(account_id).await.unwrap();
    assert_eq!(grants.len(), 3);
    assert!(grants.iter().any(|g| {
        g.kind == "initial" && g.amount_micro_usd == 2_500_000 && g.created_by.is_none()
    }));
    assert!(grants.iter().any(|g| {
        g.kind == "grant"
            && g.amount_micro_usd == 1_000_000
            && g.note.as_deref() == Some("top-up")
            && g.created_by == Some(admin_id)
    }));
    assert!(grants.iter().any(|g| {
        g.kind == "revoke"
            && g.amount_micro_usd == -500_000
            && g.note.as_deref() == Some("adjust")
            && g.created_by == Some(admin_id)
    }));

    // Deployment model usage recording (idempotent) and filtered listing.
    let make_usage = |key: &str, space_id: Id, cost: u64, created_at: i64| DeploymentUsageDebit {
        idempotency_key: key.to_owned(),
        space_id,
        subject: None,
        provider_id: provider2.id,
        model_id: Some(model2.id),
        model_name: model2.name.clone(),
        usage: neha::usage::Usage {
            uncached_input: 100,
            cache_read: 50,
            cache_write: 25,
            output: 40,
            reasoning: 10,

            web_search_requests: 0,
        },
        cost_micro_usd: cost,
        cache_savings_micro_usd: 15,
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-11".to_owned(),
    };
    let d1 = make_usage("usage:a:1", space_a, 400, 10_000);
    assert!(
        host.record_deployment_usage(&d1, Some(account_id))
            .await
            .unwrap()
    );
    assert!(
        !host
            .record_deployment_usage(&d1, Some(account_id))
            .await
            .unwrap(),
        "replayed model usage key must not double-debit"
    );
    assert!(
        host.record_deployment_usage(
            &make_usage("usage:b:1", space_b, 200, 15_000),
            Some(other_account_id)
        )
        .await
        .unwrap()
    );
    assert!(
        host.record_deployment_usage(
            &make_usage("usage:a:2", space_a, 600, 20_000),
            Some(account_id)
        )
        .await
        .unwrap()
    );
    assert_eq!(
        host.account_credit(account_id)
            .await
            .unwrap()
            .unwrap()
            .spent_micro_usd,
        1_000
    );
    let space_a_usage = host
        .list_deployment_usage(None, Some(space_a))
        .await
        .unwrap();
    assert_eq!(
        space_a_usage
            .iter()
            .map(|r| r.created_at)
            .collect::<Vec<_>>(),
        vec![20_000, 10_000]
    );
    assert_eq!(space_a_usage[0].cost_micro_usd, 600);
    assert_eq!(space_a_usage[0].cache_savings_micro_usd, 15);
    assert_eq!(space_a_usage[0].usage.uncached_input, 100);
    assert_eq!(space_a_usage[0].model_id, Some(model2.id));

    let recent_usage = host
        .list_deployment_usage(Some(15_000), None)
        .await
        .unwrap();
    assert_eq!(
        recent_usage
            .iter()
            .map(|r| r.created_at)
            .collect::<Vec<_>>(),
        vec![20_000, 15_000]
    );

    // SQL-aggregated Deployment usage reports match the same grouping rules
    // as the row-based report, without loading ledger rows.
    let aggregate_space_a = Id::new();
    let aggregate_space_b = Id::new();
    let aggregate_account_a = Id::new();
    let aggregate_account_b = Id::new();
    let aggregate_cutoff = 9_000_000_000_000_000_i64;
    let aggregate_usage = |key: &str,
                           space: Id,
                           model: &str,
                           usage: neha::usage::Usage,
                           cost: u64,
                           savings: u64,
                           created_at: i64,
                           day: &str| DeploymentUsageDebit {
        idempotency_key: format!("{key}-{}", unique_suffix()),
        space_id: space,
        subject: None,
        provider_id: provider2.id,
        model_id: None,
        model_name: model.to_owned(),
        usage,
        cost_micro_usd: cost,
        cache_savings_micro_usd: savings,
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: day.to_owned(),
    };
    for debit in [
        aggregate_usage(
            "agg:a:1",
            aggregate_space_a,
            "aggregate-model",
            neha::usage::Usage {
                uncached_input: 10,
                cache_read: 5,
                cache_write: 3,
                output: 7,
                reasoning: 11,

                web_search_requests: 0,
            },
            100,
            4,
            aggregate_cutoff,
            "2026-12-20",
        ),
        aggregate_usage(
            "agg:a:2",
            aggregate_space_a,
            "aggregate-model",
            neha::usage::Usage {
                uncached_input: 20,
                output: 10,
                reasoning: 5,
                ..neha::usage::Usage::default()
            },
            200,
            2,
            aggregate_cutoff + 1,
            "2026-12-20",
        ),
        aggregate_usage(
            "agg:b:1",
            aggregate_space_b,
            "other-model",
            neha::usage::Usage {
                uncached_input: 100,
                cache_read: 50,
                cache_write: 25,
                output: 75,
                reasoning: 200,

                web_search_requests: 0,
            },
            300,
            7,
            aggregate_cutoff + 2,
            "2026-12-21",
        ),
    ] {
        let acct = if debit.space_id == aggregate_space_a {
            aggregate_account_a
        } else {
            aggregate_account_b
        };
        assert!(
            host.record_deployment_usage(&debit, Some(acct))
                .await
                .unwrap()
        );
    }

    let compute_a_computer = Id::new();
    let compute_b_computer = Id::new();
    let compute_debit = |key: &str,
                         space: Id,
                         computer: Id,
                         session: &str,
                         seconds: u64,
                         cost: u64,
                         created_at: i64,
                         day: &str| ComputeUsageDebit {
        idempotency_key: format!("{key}-{}", unique_suffix()),
        space_id: space,
        subject: None,
        computer_id: computer,
        session_id: session.to_owned(),
        slice_index: 0,
        duration_seconds: seconds,
        rate_micro_usd_per_hour: 60_000,
        cost_micro_usd: cost,
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: day.to_owned(),
    };
    for debit in [
        compute_debit(
            "agg-compute:a:1",
            aggregate_space_a,
            compute_a_computer,
            "s1",
            30,
            50,
            aggregate_cutoff,
            "2026-12-20",
        ),
        compute_debit(
            "agg-compute:a:2",
            aggregate_space_a,
            compute_a_computer,
            "s1",
            40,
            70,
            aggregate_cutoff + 1,
            "2026-12-20",
        ),
        compute_debit(
            "agg-compute:a:3",
            aggregate_space_a,
            compute_a_computer,
            "s2",
            15,
            10,
            aggregate_cutoff + 2,
            "2026-12-21",
        ),
        compute_debit(
            "agg-compute:b:1",
            aggregate_space_b,
            compute_b_computer,
            "s1",
            5,
            5,
            aggregate_cutoff,
            "2026-12-20",
        ),
        compute_debit(
            "agg-compute:b:2",
            aggregate_space_b,
            compute_b_computer,
            "s3",
            7,
            7,
            aggregate_cutoff + 1,
            "2026-12-21",
        ),
    ] {
        let acct = if debit.space_id == aggregate_space_a {
            aggregate_account_a
        } else {
            aggregate_account_b
        };
        host.record_host_compute_usage(&debit, Some(acct))
            .await
            .unwrap();
    }

    let models = host
        .deployment_model_usage_aggregate(Some(aggregate_cutoff), None, None)
        .await
        .unwrap();
    assert_eq!(models.calls, 3);
    assert_eq!(
        models.usage,
        neha::usage::Usage {
            uncached_input: 130,
            cache_read: 55,
            cache_write: 28,
            output: 92,
            reasoning: 216,

            web_search_requests: 0,
        }
    );
    assert_eq!(models.cost_micro_usd, 600);
    assert_eq!(models.cache_savings_micro_usd, 13);
    assert_eq!(
        models
            .daily
            .iter()
            .map(|day| (day.day.as_str(), day.calls, day.tokens, day.cost_micro_usd))
            .collect::<Vec<_>>(),
        vec![("2026-12-20", 2, 55, 300), ("2026-12-21", 1, 250, 300),],
        "daily tokens sum the four budgeted columns and never reasoning"
    );
    let mut model_spaces = models
        .spaces
        .iter()
        .map(|space| (space.space_id, space.calls, space.cost_micro_usd))
        .collect::<Vec<_>>();
    model_spaces.sort_unstable();
    let mut expected_model_spaces = vec![(aggregate_space_a, 2, 300), (aggregate_space_b, 1, 300)];
    expected_model_spaces.sort_unstable();
    assert_eq!(model_spaces, expected_model_spaces);
    assert_eq!(
        models
            .models
            .iter()
            .map(|model| (model.model_name.as_str(), model.calls, model.cost_micro_usd))
            .collect::<Vec<_>>(),
        vec![("aggregate-model", 2, 300), ("other-model", 1, 300)]
    );

    let compute = host
        .deployment_compute_usage_aggregate(Some(aggregate_cutoff), None, None)
        .await
        .unwrap();
    assert_eq!(compute.cost_micro_usd, 142);
    assert_eq!(compute.seconds, 97);
    assert_eq!(
        compute.sessions, 4,
        "sessions are each Space's distinct count summed, so a shared session id in two Spaces counts twice"
    );
    let mut compute_spaces = compute
        .spaces
        .iter()
        .map(|space| {
            (
                space.space_id,
                space.sessions,
                space.seconds,
                space.cost_micro_usd,
            )
        })
        .collect::<Vec<_>>();
    compute_spaces.sort_unstable();
    let mut expected_compute_spaces = vec![
        (aggregate_space_a, 2, 85, 130),
        (aggregate_space_b, 2, 12, 12),
    ];
    expected_compute_spaces.sort_unstable();
    assert_eq!(compute_spaces, expected_compute_spaces);
    let mut compute_computers = compute
        .computers
        .iter()
        .map(|computer| {
            (
                computer.computer_id,
                computer.sessions,
                computer.seconds,
                computer.cost_micro_usd,
            )
        })
        .collect::<Vec<_>>();
    compute_computers.sort_unstable();
    let mut expected_compute_computers = vec![
        (compute_a_computer, 2, 85, 130),
        (compute_b_computer, 2, 12, 12),
    ];
    expected_compute_computers.sort_unstable();
    assert_eq!(compute_computers, expected_compute_computers);
    assert_eq!(
        compute
            .daily
            .iter()
            .map(|day| (day.day.as_str(), day.cost_micro_usd, day.seconds))
            .collect::<Vec<_>>(),
        vec![("2026-12-20", 125, 75), ("2026-12-21", 17, 22),]
    );
    let filtered_models = host
        .deployment_model_usage_aggregate(Some(aggregate_cutoff), Some(aggregate_space_a), None)
        .await
        .unwrap();
    assert_eq!(
        (filtered_models.calls, filtered_models.cost_micro_usd),
        (2, 300)
    );
    let filtered_models_by_acct = host
        .deployment_model_usage_aggregate(Some(aggregate_cutoff), None, Some(aggregate_account_a))
        .await
        .unwrap();
    assert_eq!(
        (
            filtered_models_by_acct.calls,
            filtered_models_by_acct.cost_micro_usd
        ),
        (2, 300)
    );
    let filtered_compute = host
        .deployment_compute_usage_aggregate(Some(aggregate_cutoff), Some(aggregate_space_a), None)
        .await
        .unwrap();
    assert_eq!(
        (
            filtered_compute.sessions,
            filtered_compute.seconds,
            filtered_compute.cost_micro_usd
        ),
        (2, 85, 130)
    );
    let filtered_compute_by_acct = host
        .deployment_compute_usage_aggregate(Some(aggregate_cutoff), None, Some(aggregate_account_a))
        .await
        .unwrap();
    assert_eq!(
        (
            filtered_compute_by_acct.sessions,
            filtered_compute_by_acct.seconds,
            filtered_compute_by_acct.cost_micro_usd
        ),
        (2, 85, 130)
    );
    fixture.finish().await;
}

async fn operator_claim_invitations_and_email_lifecycle_contract<F: ContractFixture>() {
    // 1. Local Operator claim on a fresh deployment.
    {
        let local_fixture = F::open().await;
        let host = &local_fixture.host;
        assert!(!host.has_accounts().await.unwrap());
        let now = Timestamp::now().as_microseconds();
        host.create_operator_token(&[1; 32], now - 1).await.unwrap();
        assert!(matches!(
            host.setup_ready(&[1; 32]).await,
            Err(HostError::Token)
        ));
        host.create_operator_token(&[2; 32], now + 60_000_000)
            .await
            .unwrap();
        host.setup_ready(&[2; 32]).await.unwrap();
        assert!(matches!(
            host.claim_local_operator(&[2; 32], " bad", "Op", "hash", 5)
                .await,
            Err(HostError::InvalidUsername(_))
        ));
        // Validation error never spends the setup token.
        host.setup_ready(&[2; 32]).await.unwrap();
        let local_op = host
            .claim_local_operator(&[2; 32], "LocalAdmin", "Local Admin", "hash", 5)
            .await
            .unwrap();
        assert!(local_op.is_operator);
        assert_eq!(local_op.email, None);
        assert_eq!(local_op.username.as_deref(), Some("localadmin"));
        assert_eq!(local_op.space_quota, 5);
        assert!(host.has_accounts().await.unwrap());
        assert!(matches!(
            host.setup_ready(&[2; 32]).await,
            Err(HostError::AlreadyInitialized)
        ));
        assert!(matches!(
            host.claim_local_operator(&[2; 32], "other", "Other", "hash", 1)
                .await,
            Err(HostError::AlreadyInitialized)
        ));
        local_fixture.finish().await;
    }

    // 2. Email Operator claim (with setup-token replacement) and account listing.
    let fixture = F::open().await;
    let host = &fixture.host;
    assert!(!host.has_accounts().await.unwrap());
    let now = Timestamp::now().as_microseconds();
    host.create_operator_token(&[10; 32], now + 60_000_000)
        .await
        .unwrap();
    host.create_operator_token(&[11; 32], now + 60_000_000)
        .await
        .unwrap();
    assert!(matches!(
        host.setup_ready(&[10; 32]).await,
        Err(HostError::Token)
    ));
    host.setup_ready(&[11; 32]).await.unwrap();
    let operator = host
        .claim_operator(&[11; 32], "Op@Example.COM", "Operator", "op-hash", 5)
        .await
        .unwrap();
    assert!(operator.is_operator);
    assert_eq!(operator.email.as_deref(), Some("op@example.com"));
    assert!(host.has_accounts().await.unwrap());
    assert!(matches!(
        host.claim_operator(&[11; 32], "second@example.com", "Second", "hash", 1)
            .await,
        Err(HostError::AlreadyInitialized)
    ));

    // 3. Account invitations: live/expired expires flags, quota check, revoke, accept, rollback.
    assert!(matches!(
        host.create_account_invitation(operator.id, 0, Duration::from_secs(60))
            .await,
        Err(HostError::Invitation(_))
    ));
    let (live_token, live_inv) = host
        .create_account_invitation(operator.id, 4, Duration::from_secs(60))
        .await
        .unwrap();
    let (expired_token, expired_inv) = host
        .create_account_invitation(operator.id, 2, Duration::ZERO)
        .await
        .unwrap();
    let (revoked_token, revoked_inv) = host
        .create_account_invitation(operator.id, 3, Duration::from_secs(60))
        .await
        .unwrap();
    assert!(!live_inv.expires);
    assert!(expired_inv.expires);
    assert_eq!(
        host.live_invitation_quota(&live_token).await.unwrap(),
        Some(4)
    );
    assert_eq!(
        host.live_invitation_quota(&expired_token).await.unwrap(),
        None
    );

    let listed = host.list_account_invitations().await.unwrap();
    let listed_live = listed.iter().find(|i| i.id == live_inv.id).unwrap();
    let listed_expired = listed.iter().find(|i| i.id == expired_inv.id).unwrap();
    assert!(
        !listed_live.expires,
        "live invitation must report expires == false"
    );
    assert!(
        listed_expired.expires,
        "expired invitation must report expires == true"
    );

    assert!(
        host.revoke_account_invitation(revoked_inv.id)
            .await
            .unwrap()
    );
    assert!(
        !host
            .revoke_account_invitation(revoked_inv.id)
            .await
            .unwrap()
    );
    assert_eq!(
        host.live_invitation_quota(&revoked_token).await.unwrap(),
        None
    );

    let member = host
        .create_account("member@example.com", "Member", "hash", false, 2)
        .await
        .unwrap();
    let (same_quota_token, _) = host
        .create_account_invitation(operator.id, 2, Duration::from_secs(60))
        .await
        .unwrap();
    let (unchanged, raised) = host
        .accept_account_invitation(&same_quota_token, member.id)
        .await
        .unwrap();
    assert!(!raised);
    assert_eq!(unchanged.space_quota, 2);
    assert_eq!(
        host.live_invitation_quota(&same_quota_token).await.unwrap(),
        Some(2),
        "non-raising acceptance must not consume the invitation"
    );
    let (upgraded, raised) = host
        .accept_account_invitation(&live_token, member.id)
        .await
        .unwrap();
    assert!(raised);
    assert_eq!(upgraded.space_quota, 4);
    assert_eq!(host.live_invitation_quota(&live_token).await.unwrap(), None);
    assert!(
        !host.revoke_account_invitation(live_inv.id).await.unwrap(),
        "used invitation cannot be revoked"
    );
    assert!(matches!(
        host.accept_account_invitation(&expired_token, member.id)
            .await,
        Err(HostError::Invitation(_))
    ));
    let invite_code = host
        .create_email_code("invite", "member@example.com", Duration::from_secs(60))
        .await
        .unwrap();
    assert!(matches!(
        host.redeem_account_invitation(
            &same_quota_token,
            "member@example.com",
            "Dup",
            "hash",
            &[19; 32],
            Some(&invite_code),
            true,
            None,
        )
        .await,
        Err(HostError::EmailTaken)
    ));
    assert!(
        host.consume_email_code("invite", "member@example.com", &invite_code)
            .await
            .unwrap(),
        "failed invitation redemption must roll back the email code"
    );
    let all_accounts = host.all_accounts().await.unwrap();
    assert_eq!(all_accounts.len(), 2);

    // 4. Email codes: replacement, check without spending, single-use consume, 5-attempt lockout, expiry.
    let first_code = host
        .create_email_code("signup", "Code@Example.com", Duration::from_secs(60))
        .await
        .unwrap();
    let second_code = host
        .create_email_code("signup", "code@example.com", Duration::from_secs(60))
        .await
        .unwrap();
    assert!(
        !host
            .check_email_code("signup", "code@example.com", &first_code)
            .await
            .unwrap()
    );
    assert!(
        host.check_email_code("signup", "code@example.com", &second_code)
            .await
            .unwrap()
    );
    assert!(
        host.consume_email_code("signup", "code@example.com", &second_code)
            .await
            .unwrap()
    );
    assert!(
        !host
            .consume_email_code("signup", "code@example.com", &second_code)
            .await
            .unwrap()
    );

    let lock_code = host
        .create_email_code("lock", "lock@example.com", Duration::from_secs(60))
        .await
        .unwrap();
    let wrong_code = if lock_code == "000000" {
        "000001"
    } else {
        "000000"
    };
    for _ in 0..5 {
        assert!(
            !host
                .consume_email_code("lock", "lock@example.com", wrong_code)
                .await
                .unwrap()
        );
    }
    assert!(
        !host
            .consume_email_code("lock", "lock@example.com", &lock_code)
            .await
            .unwrap(),
        "five wrong attempts must lock the email code"
    );

    let expired_code = host
        .create_email_code("expired", "exp@example.com", Duration::ZERO)
        .await
        .unwrap();
    assert!(
        !host
            .check_email_code("expired", "exp@example.com", &expired_code)
            .await
            .unwrap()
    );
    assert!(
        !host
            .consume_email_code("expired", "exp@example.com", &expired_code)
            .await
            .unwrap()
    );

    // 5. mark_email_verified_for, verify_account_email, reset_password, set_password_hash & revoke.
    let proved = host
        .create_account("proved@example.com", "Proved", "hash", false, 1)
        .await
        .unwrap();
    assert!(
        !host
            .mark_email_verified_for(proved.id, "elsewhere@example.com")
            .await
            .unwrap()
    );
    assert!(
        host.mark_email_verified_for(proved.id, "Proved@Example.COM")
            .await
            .unwrap()
    );
    assert!(
        host.account(proved.id)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );

    let reset_acct = host
        .create_account("reset@example.com", "Reset", "old-hash", false, 1)
        .await
        .unwrap();
    let reset_session = host
        .create_session(reset_acct.id, "browser", "Web", &[40; 32])
        .await
        .unwrap();
    let reset_space = host
        .insert_space(Id::new(), "reset-space", "Reset Space", reset_acct.id)
        .await
        .unwrap();
    host.activate_space(reset_space.id).await.unwrap();
    host.issue_space_session(reset_space.id, reset_acct.id, reset_session.id)
        .await
        .unwrap();
    let reset_code = host
        .create_email_code(
            &reset_code_purpose(reset_acct.id),
            "reset@example.com",
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert_eq!(
        host.reset_password(reset_acct.id, "reset@example.com", &reset_code, "new-hash")
            .await
            .unwrap(),
        None,
        "unverified account cannot reset password"
    );
    let wrong_addr_code = host
        .create_email_code("account", "wrong@example.com", Duration::from_secs(60))
        .await
        .unwrap();
    assert!(
        host.verify_account_email(reset_acct.id, "wrong@example.com", &wrong_addr_code)
            .await
            .unwrap()
            .is_none()
    );
    let verify_code = host
        .create_email_code("account", "reset@example.com", Duration::from_secs(60))
        .await
        .unwrap();
    assert!(
        host.verify_account_email(reset_acct.id, "reset@example.com", &verify_code)
            .await
            .unwrap()
            .unwrap()
            .email_verified
    );
    assert_eq!(
        host.reset_password(reset_acct.id, "reset@example.com", "000000-bad", "new-hash")
            .await
            .unwrap(),
        None
    );
    let revoked = host
        .reset_password(reset_acct.id, "reset@example.com", &reset_code, "new-hash")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked.sessions, vec![reset_session.id]);
    assert_eq!(
        revoked.credentials,
        vec![(reset_space.id, reset_session.id)]
    );
    assert_eq!(
        host.account_password_hash(reset_acct.id)
            .await
            .unwrap()
            .as_deref(),
        Some("new-hash")
    );
    assert!(host.session_ids(reset_acct.id).await.unwrap().is_empty());
    assert!(
        host.live_space_sessions(reset_space.id)
            .await
            .unwrap()
            .is_empty()
    );

    assert!(
        host.set_password_hash(reset_acct.id, "direct-hash")
            .await
            .unwrap()
    );
    assert!(!host.set_password_hash(Id::new(), "x").await.unwrap());
    let keep_s = host
        .create_session(reset_acct.id, "browser", "Keep", &[41; 32])
        .await
        .unwrap();
    let drop_s = host
        .create_session(reset_acct.id, "cli", "Drop", &[42; 32])
        .await
        .unwrap();
    host.issue_space_session(reset_space.id, reset_acct.id, drop_s.id)
        .await
        .unwrap();
    assert!(
        host.set_password_and_revoke(reset_acct.id, keep_s.id, "wrong-hash", "final-hash")
            .await
            .unwrap()
            .is_none()
    );
    let pw_revoked = host
        .set_password_and_revoke(reset_acct.id, keep_s.id, "direct-hash", "final-hash")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pw_revoked.sessions, vec![drop_s.id]);
    assert_eq!(pw_revoked.credentials, vec![(reset_space.id, drop_s.id)]);
    assert!(host.session_active(keep_s.id).await.unwrap());
    assert!(!host.session_active(drop_s.id).await.unwrap());

    // 6. change_email & change_email_with_code: caller survival, revocation, proof drop, boundaries.
    let mover = host
        .create_account("mover@example.com", "Mover", "hash", false, 1)
        .await
        .unwrap();
    let caller_s = host
        .create_session(mover.id, "browser", "Caller", &[43; 32])
        .await
        .unwrap();
    let other_s = host
        .create_session(mover.id, "cli", "Other", &[44; 32])
        .await
        .unwrap();
    let mover_space = host
        .insert_space(Id::new(), "mover-space", "Mover Space", mover.id)
        .await
        .unwrap();
    host.activate_space(mover_space.id).await.unwrap();
    host.issue_space_session(mover_space.id, mover.id, caller_s.id)
        .await
        .unwrap();
    host.issue_space_session(mover_space.id, mover.id, other_s.id)
        .await
        .unwrap();
    let bystander_s = host
        .create_session(member.id, "browser", "Bystander", &[45; 32])
        .await
        .unwrap();

    assert!(matches!(
        host.change_email(mover.id, caller_s.id, "OP@Example.COM")
            .await,
        Err(HostError::EmailTaken)
    ));
    let stale_proof = host
        .create_email_code("reset", "mover@example.com", Duration::from_secs(300))
        .await
        .unwrap();
    let (changed, revoked) = host
        .change_email(mover.id, caller_s.id, "Moved@Example.com")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(changed.account.email.as_deref(), Some("moved@example.com"));
    assert!(!changed.account.email_verified);
    assert_eq!(changed.previous_email, "mover@example.com");
    assert!(!changed.previous_verified);
    assert_eq!(revoked.sessions, vec![other_s.id]);
    assert_eq!(revoked.credentials, vec![(mover_space.id, other_s.id)]);
    assert!(host.authenticate(&[43; 32]).await.unwrap().is_some());
    assert!(host.authenticate(&[44; 32]).await.unwrap().is_none());
    assert_eq!(
        host.live_space_sessions(mover_space.id).await.unwrap(),
        vec![(mover.id, caller_s.id)]
    );
    assert!(host.session_active(bystander_s.id).await.unwrap());
    assert!(
        !host
            .check_email_code("reset", "mover@example.com", &stale_proof)
            .await
            .unwrap()
    );
    assert!(matches!(
        host.change_email(mover.id, other_s.id, "revoked@example.com")
            .await,
        Err(HostError::Invalid(_))
    ));

    let other2_s = host
        .create_session(mover.id, "cli", "Other2", &[46; 32])
        .await
        .unwrap();
    let old_reset_code = host
        .create_email_code(
            &reset_code_purpose(mover.id),
            "moved@example.com",
            Duration::from_secs(300),
        )
        .await
        .unwrap();
    let change_code = host
        .create_email_code(
            &email_change_code_purpose(mover.id),
            "verified-move@example.com",
            Duration::from_secs(300),
        )
        .await
        .unwrap();
    let wrong_change = if change_code == "000000" {
        "000001"
    } else {
        "000000"
    };
    assert!(
        host.change_email_with_code(
            mover.id,
            caller_s.id,
            "verified-move@example.com",
            wrong_change
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(host.session_active(other2_s.id).await.unwrap());

    let (verified_move, move_revoked) = host
        .change_email_with_code(
            mover.id,
            caller_s.id,
            "Verified-Move@Example.com",
            &change_code,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        verified_move.account.email.as_deref(),
        Some("verified-move@example.com")
    );
    assert!(verified_move.account.email_verified);
    assert_eq!(move_revoked.sessions, vec![other2_s.id]);
    assert!(
        host.change_email_with_code(
            mover.id,
            caller_s.id,
            "verified-move@example.com",
            &change_code,
        )
        .await
        .unwrap()
        .is_none(),
        "spent change code cannot be reused"
    );
    assert_eq!(
        host.reset_password(mover.id, "moved@example.com", &old_reset_code, "hijacked")
            .await
            .unwrap(),
        None,
        "reset proof issued for old address must not cross an address change"
    );
    assert!(
        host.change_email(mover.id, caller_s.id, "unproved@example.com")
            .await
            .unwrap()
            .is_none(),
        "verified email must not change without proof"
    );
    assert_eq!(
        host.account(mover.id)
            .await
            .unwrap()
            .unwrap()
            .email
            .as_deref(),
        Some("verified-move@example.com")
    );
    fixture.finish().await;
}

async fn sessions_handoffs_and_offline_recovery_contract<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    let alice_email = unique_email("alice");
    let alice_moved_email = unique_email("alice-moved");

    // 1. create_session_checked rejects stale password hash and moved email.
    let alice = host
        .create_account(&alice_email, "Alice", "old-hash", false, 2)
        .await
        .unwrap();
    let alice_main_token = unique_token();
    let s0 = host
        .create_session(alice.id, "browser", "Main", &alice_main_token)
        .await
        .unwrap();
    host.set_password_hash(alice.id, "new-hash").await.unwrap();
    assert!(matches!(
        host.create_session_checked(
            alice.id,
            "old-hash",
            None,
            "browser",
            "Stale",
            &unique_token(),
        )
        .await,
        Err(HostError::AccountDisabled)
    ));
    let _s1 = host
        .create_session_checked(
            alice.id,
            "new-hash",
            Some(alice_email.as_str()),
            "browser",
            "Checked",
            &unique_token(),
        )
        .await
        .unwrap();
    host.change_email(alice.id, s0.id, &alice_moved_email)
        .await
        .unwrap()
        .unwrap();
    let old_address_token = unique_token();
    assert!(matches!(
        host.create_session_checked(
            alice.id,
            "new-hash",
            Some(alice_email.as_str()),
            "browser",
            "OldAddr",
            &old_address_token,
        )
        .await,
        Err(HostError::AccountDisabled)
    ));
    assert!(
        host.authenticate(&old_address_token)
            .await
            .unwrap()
            .is_none()
    );
    let s2_token = unique_token();
    let s2 = host
        .create_session_checked(
            alice.id,
            "new-hash",
            Some(alice_moved_email.as_str()),
            "cli",
            "Terminal",
            &s2_token,
        )
        .await
        .unwrap();

    // 2. sessions_for metadata, session_ids, touch_session, scoped revocations, revoke_all.
    let passkey_credential = format!("pk-cred-{}", unique_suffix()).into_bytes();
    host.add_passkey(alice.id, s0.id, &passkey_credential, "{}", Some("Key"))
        .await
        .unwrap();
    let passkey_token = unique_token();
    let pk_s = host
        .finish_passkey_sign_in(
            alice.id,
            &passkey_credential,
            "browser",
            "Passkey Web",
            &passkey_token,
            Box::new(|_| Ok(None)),
        )
        .await
        .unwrap();
    let live = host.sessions_for(alice.id).await.unwrap();
    assert_eq!(live.len(), 3);
    let pk_row = live.iter().find(|s| s.id == pk_s.id).unwrap();
    assert_eq!(pk_row.kind, "browser");
    assert_eq!(pk_row.name, "Passkey Web");
    assert_eq!(pk_row.passkey_id, Some(passkey_credential));
    assert_eq!(host.session_ids(alice.id).await.unwrap().len(), 3);
    host.touch_session(s2.id).await.unwrap();
    assert!(host.session_active(s2.id).await.unwrap());

    let bob_email = unique_email("bob");
    let bob = host
        .create_account(&bob_email, "Bob", "hash", false, 1)
        .await
        .unwrap();
    let space_address = unique_address("sess-space");
    let space = host
        .insert_space(Id::new(), &space_address, "Sess Space", alice.id)
        .await
        .unwrap();
    host.activate_space(space.id).await.unwrap();
    host.ensure_space_member(space.id, bob.id, "member")
        .await
        .unwrap();
    host.issue_space_session(space.id, alice.id, s2.id)
        .await
        .unwrap();
    assert!(
        host.revoke_session_for_account(bob.id, s2.id)
            .await
            .unwrap()
            .is_none(),
        "another Account cannot revoke someone else's Session"
    );
    let revoked_one = host
        .revoke_session_for_account(alice.id, s2.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked_one.sessions, vec![s2.id]);
    assert_eq!(revoked_one.credentials, vec![(space.id, s2.id)]);
    assert!(!host.session_active(s2.id).await.unwrap());

    assert!(
        host.revoke_all_for_caller(alice.id, s2.id)
            .await
            .unwrap()
            .is_none(),
        "revoked caller cannot revoke all Sessions"
    );
    let revoked_all = host
        .revoke_all_for_caller(alice.id, s0.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked_all.sessions.len(), 2);
    assert!(revoked_all.sessions.contains(&s0.id));
    assert!(revoked_all.sessions.contains(&pk_s.id));
    assert!(host.session_ids(alice.id).await.unwrap().is_empty());

    let bob_s1 = host
        .create_session(bob.id, "browser", "B1", &unique_token())
        .await
        .unwrap();
    let _bob_s2 = host
        .create_session(bob.id, "cli", "B2", &unique_token())
        .await
        .unwrap();
    host.issue_space_session(space.id, bob.id, bob_s1.id)
        .await
        .unwrap();
    host.revoke_all(bob.id).await.unwrap();
    assert!(host.session_ids(bob.id).await.unwrap().is_empty());
    assert!(
        host.live_space_sessions_for_account(space.id, bob.id)
            .await
            .unwrap()
            .is_empty()
    );
    host.revoke_all(Id::new()).await.unwrap();

    // 3. Handoffs, Space sessions, resolution, and per-Space revocation.
    let space2_address = unique_address("sess-space-b");
    let space2 = host
        .insert_space(Id::new(), &space2_address, "Sess Space 2", alice.id)
        .await
        .unwrap();
    host.activate_space(space2.id).await.unwrap();
    let h1 = host
        .create_session(alice.id, "browser", "H1", &unique_token())
        .await
        .unwrap();
    let h2 = host
        .create_session(bob.id, "browser", "H2", &unique_token())
        .await
        .unwrap();
    let outsider_email = unique_email("outsider");
    let outsider = host
        .create_account(&outsider_email, "Outsider", "hash", false, 1)
        .await
        .unwrap();
    assert_eq!(
        host.host_session_account(space.id, h1.id).await.unwrap(),
        Some(alice.id)
    );
    assert_eq!(
        host.space_session_account(space.id, h1.id).await.unwrap(),
        None
    );

    let now = Timestamp::now().as_microseconds();
    let missing_handoff_hash = unique_token();
    assert!(matches!(
        host.create_handoff(
            &missing_handoff_hash,
            space.id,
            outsider.id,
            h1.id,
            now + 60_000_000
        )
        .await,
        Err(HostError::SpaceNotFound)
    ));
    let expired_handoff_hash = unique_token();
    host.create_handoff(&expired_handoff_hash, space.id, alice.id, h1.id, now - 1)
        .await
        .unwrap();
    assert!(
        host.consume_handoff(&expired_handoff_hash, space.id)
            .await
            .unwrap()
            .is_none()
    );

    let handoff_hash = unique_token();
    host.create_handoff(&handoff_hash, space.id, alice.id, h1.id, now + 60_000_000)
        .await
        .unwrap();
    assert!(matches!(
        host.issue_space_session_from_handoff(space.id, alice.id, h1.id, &handoff_hash)
            .await,
        Err(HostError::SpaceNotFound)
    ));
    assert!(
        host.consume_handoff(&handoff_hash, space2.id)
            .await
            .unwrap()
            .is_none()
    );
    let consumed = host
        .consume_handoff(&handoff_hash, space.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(consumed.account_id, alice.id);
    assert_eq!(consumed.host_session_id, h1.id);
    assert!(
        host.consume_handoff(&handoff_hash, space.id)
            .await
            .unwrap()
            .is_none()
    );
    let space_token = host
        .issue_space_session_from_handoff(space.id, alice.id, h1.id, &handoff_hash)
        .await
        .unwrap();
    let resolved = host
        .resolve_space_session(space.id, &space_token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.space_id, space.id);
    assert_eq!(resolved.account_id, alice.id);
    assert_eq!(resolved.host_session_id, h1.id);
    assert!(
        host.resolve_space_session(space2.id, &space_token)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        host.resolve_space_session(space.id, "wrong-token")
            .await
            .unwrap()
            .is_none()
    );

    host.issue_space_session(space.id, bob.id, h2.id)
        .await
        .unwrap();
    host.issue_space_session(space2.id, alice.id, h1.id)
        .await
        .unwrap();
    assert_eq!(
        host.space_session_account(space.id, h1.id).await.unwrap(),
        Some(alice.id)
    );
    let live_space = host.live_space_sessions(space.id).await.unwrap();
    assert_eq!(live_space.len(), 2);
    assert!(live_space.contains(&(alice.id, h1.id)));
    assert!(live_space.contains(&(bob.id, h2.id)));

    host.revoke_space_session(space.id, h1.id).await.unwrap();
    assert!(
        host.resolve_space_session(space.id, &space_token)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        host.space_session_account(space.id, h1.id).await.unwrap(),
        None
    );
    assert_eq!(
        host.live_space_sessions(space.id).await.unwrap(),
        vec![(bob.id, h2.id)]
    );
    assert!(host.session_active(h1.id).await.unwrap());
    assert_eq!(
        host.space_session_account(space2.id, h1.id).await.unwrap(),
        Some(alice.id)
    );

    // 4. Offline password and Authenticator recovery clear Sessions, Space credentials, and handoffs.
    let ada_username = unique_username("ada");
    let ada = host
        .create_local_account(&ada_username, "Ada", "old-hash", true, 1)
        .await
        .unwrap();
    let ada_session_token = unique_token();
    let ada_session = host
        .create_session(ada.id, "cli", "Terminal", &ada_session_token)
        .await
        .unwrap();
    let home_address = unique_address("home");
    let home = host
        .insert_space(Id::new(), &home_address, "Home", ada.id)
        .await
        .unwrap();
    host.activate_space(home.id).await.unwrap();
    host.issue_space_session(home.id, ada.id, ada_session.id)
        .await
        .unwrap();
    let first_recovery_handoff = unique_token();
    host.create_handoff(
        &first_recovery_handoff,
        home.id,
        ada.id,
        ada_session.id,
        now + 60_000_000,
    )
    .await
    .unwrap();
    host.put_authenticator(ada.id, b"sealed-seed", now)
        .await
        .unwrap();
    host.confirm_authenticator(ada.id, b"sealed-seed", 1, now + 1)
        .await
        .unwrap();
    assert!(matches!(
        host.create_session_checked(ada.id, "old-hash", None, "cli", "X", &unique_token(),)
            .await,
        Err(HostError::AuthenticatorRequired)
    ));

    let pw_rec = host
        .recover_password_offline(ada.id, "recovered-hash")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pw_rec.account_id, ada.id);
    assert_eq!(pw_rec.revoked.sessions, vec![ada_session.id]);
    assert_eq!(pw_rec.revoked.credentials, vec![(home.id, ada_session.id)]);
    assert!(!pw_rec.removed_authenticator);
    assert_eq!(pw_rec.revoked_handoffs, 1);
    assert_eq!(
        host.account_password_hash(ada.id).await.unwrap().as_deref(),
        Some("recovered-hash")
    );
    assert!(host.authenticator(ada.id).await.unwrap().is_some());
    assert!(host.sessions_for(ada.id).await.unwrap().is_empty());
    assert!(
        host.consume_handoff(&first_recovery_handoff, home.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        host.recover_password_offline(Id::new(), "x")
            .await
            .unwrap()
            .is_none()
    );

    let ada_session2 = host
        .create_session(ada.id, "cli", "Terminal 2", &unique_token())
        .await
        .unwrap();
    let second_recovery_handoff = unique_token();
    host.create_handoff(
        &second_recovery_handoff,
        home.id,
        ada.id,
        ada_session2.id,
        now + 60_000_000,
    )
    .await
    .unwrap();
    let auth_rec = host
        .recover_authenticator_offline(ada.id)
        .await
        .unwrap()
        .unwrap();
    assert!(auth_rec.removed_authenticator);
    assert_eq!(auth_rec.revoked.sessions, vec![ada_session2.id]);
    assert_eq!(auth_rec.revoked_handoffs, 1);
    assert!(host.authenticator(ada.id).await.unwrap().is_none());
    assert!(host.sessions_for(ada.id).await.unwrap().is_empty());
    assert!(
        host.consume_handoff(&second_recovery_handoff, home.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        host.recover_authenticator_offline(Id::new())
            .await
            .unwrap()
            .is_none()
    );
    fixture.finish().await;
}

async fn spaces_invitations_and_memberships_contract<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    let suffix = unique_suffix();
    let alice_login = format!("Alice-{suffix}");
    let alice_username = format!("alice-{suffix}");

    // 1. Local ASCII case-folded usernames, nullable email, and validation boundaries.
    let alice = host
        .create_local_account(&alice_login, "Alice", "hash", false, 1)
        .await
        .unwrap();
    assert_eq!(alice.email, None);
    assert_eq!(alice.username.as_deref(), Some(alice_username.as_str()));
    let (found, hash) = host
        .account_by_username(&alice_username.to_ascii_uppercase())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.id, alice.id);
    assert_eq!(hash, "hash");
    assert!(matches!(
        host.create_local_account(&alice_username, "Duplicate", "hash", false, 1)
            .await,
        Err(HostError::UsernameTaken)
    ));
    let upper_unicode = host
        .create_local_account(&format!("Ä{suffix}"), "Upper", "hash", false, 1)
        .await
        .unwrap();
    let lower_unicode = host
        .create_local_account(&format!("ä{suffix}"), "Lower", "hash", false, 1)
        .await
        .unwrap();
    assert_ne!(upper_unicode.id, lower_unicode.id);
    for invalid in ["", " leading", "trailing ", "bad\nname", "bad\tname"] {
        assert!(matches!(
            host.create_local_account(invalid, "Invalid", "hash", false, 1)
                .await,
            Err(HostError::InvalidUsername(_))
        ));
    }
    assert!(matches!(
        host.create_local_account(&"x".repeat(65), "Invalid", "hash", false, 1)
            .await,
        Err(HostError::InvalidUsername(_))
    ));

    let owner_email = format!("owner-{suffix}@example.com");
    let owner = host
        .create_account(
            &format!(" Owner-{suffix}@Example.COM "),
            "Owner",
            "hash",
            true,
            5,
        )
        .await
        .unwrap();
    assert_eq!(owner.email.as_deref(), Some(owner_email.as_str()));
    assert_eq!(owner.username, None);
    assert_eq!(
        host.account_by_email(&owner_email.to_ascii_uppercase())
            .await
            .unwrap()
            .unwrap()
            .0
            .id,
        owner.id
    );

    // 2. Space lifecycle: insert, reserve (quota, capacity, sealed address), queries, status, rename, delete, restore.
    let main_address = unique_address("main-space");
    let main_space = host
        .insert_space(Id::new(), &main_address, "Before", owner.id)
        .await
        .unwrap();
    assert_eq!(main_space.status, SpaceStatus::Creating);
    assert_eq!(
        host.space_by_address(&main_address)
            .await
            .unwrap()
            .unwrap()
            .id,
        main_space.id
    );
    assert!(!host.address_free(&main_address).await.unwrap());
    let unused_address = unique_address("unused-addr");
    assert!(host.address_free(&unused_address).await.unwrap());
    assert_eq!(
        host.spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .iter()
            .filter(|s| s.id == main_space.id)
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![main_space.id]
    );

    let now = Timestamp::now().as_microseconds();
    assert!(matches!(
        host.delete_space(main_space.id, owner.id, "Before", now)
            .await,
        Err(HostError::SpaceNotFound)
    ));
    host.activate_space(main_space.id).await.unwrap();

    // Reservation holds the last quota slot even while creating; deployment capacity caps total Spaces.
    let alice_space_address = unique_address("alice-one");
    let alice_space = host
        .reserve_space(
            Id::new(),
            &alice_space_address,
            "Alice One",
            alice.id,
            1,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        host.reserve_space(Id::new(), "alice-two", "Alice Two", alice.id, 1, None)
            .await,
        Err(HostError::Quota)
    ));
    assert!(matches!(
        host.reserve_space(Id::new(), "over-cap", "Over Cap", owner.id, 10, Some(2))
            .await,
        Err(HostError::Capacity)
    ));
    host.activate_space(alice_space.id).await.unwrap();

    assert!(matches!(
        host.set_space_status(main_space.id, SpaceStatus::Deleted)
            .await,
        Err(HostError::Invalid(_))
    ));
    assert!(
        !host
            .set_space_status(Id::new(), SpaceStatus::Disabled)
            .await
            .unwrap()
    );
    assert!(
        host.set_space_status(main_space.id, SpaceStatus::Disabled)
            .await
            .unwrap()
    );
    assert_eq!(
        host.spaces_by_status(SpaceStatus::Disabled)
            .await
            .unwrap()
            .iter()
            .filter(|s| s.id == main_space.id)
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![main_space.id]
    );
    assert!(
        host.set_space_status(main_space.id, SpaceStatus::Active)
            .await
            .unwrap()
    );

    assert!(matches!(
        host.rename_space(main_space.id, alice.id, "Hijack").await,
        Err(HostError::SpaceNotFound)
    ));
    host.rename_space(main_space.id, owner.id, "After")
        .await
        .unwrap();
    assert!(matches!(
        host.delete_space(main_space.id, owner.id, "", now).await,
        Err(HostError::ConfirmationMismatch)
    ));
    assert!(matches!(
        host.delete_space(main_space.id, owner.id, "Before", now)
            .await,
        Err(HostError::ConfirmationMismatch)
    ));
    assert!(!host.sealed_address(&main_address).await.unwrap());

    let deleted = host
        .delete_space(main_space.id, owner.id, "After", now)
        .await
        .unwrap();
    assert_eq!(deleted.status, SpaceStatus::Deleted);
    assert_eq!(deleted.deleted_at, Some(now));
    assert!(matches!(
        host.delete_space(main_space.id, owner.id, "After", now)
            .await,
        Err(HostError::SpaceNotFound)
    ));
    assert_eq!(
        host.all_spaces()
            .await
            .unwrap()
            .iter()
            .filter(|s| s.id == main_space.id || s.id == alice_space.id)
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![alice_space.id]
    );
    let our_rows = host
        .all_space_rows()
        .await
        .unwrap()
        .into_iter()
        .filter(|s| s.id == main_space.id || s.id == alice_space.id)
        .map(|s| s.id)
        .collect::<Vec<_>>();
    assert_eq!(our_rows.len(), 2);
    assert!(our_rows.contains(&main_space.id));
    assert!(our_rows.contains(&alice_space.id));
    assert_eq!(
        host.deleted_spaces()
            .await
            .unwrap()
            .iter()
            .filter(|s| s.id == main_space.id || s.id == alice_space.id)
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![main_space.id]
    );
    assert!(host.sealed_address(&main_address).await.unwrap());
    assert!(host.addresses().await.unwrap().contains(&main_address));
    assert!(matches!(
        host.reserve_space(Id::new(), &main_address, "Reuse", owner.id, 10, None)
            .await,
        Err(HostError::AddressTaken)
    ));

    // Releasing a sealed address never frees one owned by an existing Space row.
    assert!(host.release_sealed_address(&main_address).await.unwrap());
    assert!(!host.release_sealed_address(&main_address).await.unwrap());
    assert!(!host.address_free(&main_address).await.unwrap());
    let restored = host.restore_deleted_space(main_space.id).await.unwrap();
    assert_eq!(restored.status, SpaceStatus::Active);
    assert_eq!(restored.deleted_at, None);
    assert!(!host.address_free(&main_address).await.unwrap());

    // After purging a deleted Space row, its sealed address still blocks reserve_space until released.
    let sealed_address = unique_address("sealed-only");
    let purged = host
        .reserve_space(Id::new(), &sealed_address, "Sealed", owner.id, 10, None)
        .await
        .unwrap();
    host.activate_space(purged.id).await.unwrap();
    host.delete_space(purged.id, owner.id, "Sealed", now)
        .await
        .unwrap();
    host.delete_space_row(purged.id).await.unwrap();
    assert!(host.sealed_address(&sealed_address).await.unwrap());
    assert!(!host.address_free(&sealed_address).await.unwrap());
    assert!(host.addresses().await.unwrap().contains(&sealed_address));
    assert!(matches!(
        host.reserve_space(Id::new(), &sealed_address, "Reuse", owner.id, 10, None)
            .await,
        Err(HostError::AddressTaken)
    ));
    assert!(host.release_sealed_address(&sealed_address).await.unwrap());
    assert!(host.address_free(&sealed_address).await.unwrap());

    // 3. Space invitations, rollback preserving email code, and Local Space registration.
    let (inv_tok, inv) = host
        .create_space_invitation(
            owner.id,
            main_space.id,
            Duration::from_secs(60),
            Some("team"),
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();
    let (_exp_tok, exp_inv) = host
        .create_space_invitation(
            owner.id,
            main_space.id,
            Duration::ZERO,
            Some("old"),
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();
    let (rev_tok, rev_inv) = host
        .create_space_invitation(
            owner.id,
            main_space.id,
            Duration::from_secs(60),
            Some("withdraw"),
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();
    let (reg_tok, reg_inv) = host
        .create_space_invitation(
            owner.id,
            main_space.id,
            Duration::from_secs(60),
            Some("register"),
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();

    assert_eq!(
        host.space_invitation(&inv_tok).await.unwrap().unwrap().id,
        inv.id
    );
    assert_eq!(
        host.live_space_invitation(&inv_tok)
            .await
            .unwrap()
            .unwrap()
            .id,
        inv.id
    );
    assert_eq!(
        host.space_invitation_info(&inv_tok).await.unwrap(),
        Some((main_space.id, owner.id, inv.expires_at, false))
    );
    assert_eq!(host.space_invitation_used_by(&inv_tok).await.unwrap(), None);

    assert!(
        host.revoke_space_invitation(main_space.id, rev_inv.id)
            .await
            .unwrap()
    );
    assert!(matches!(
        host.revoke_space_invitation(main_space.id, rev_inv.id)
            .await,
        Err(HostError::InvitationNotPending)
    ));
    assert!(
        !host
            .revoke_space_invitation(main_space.id, Id::new())
            .await
            .unwrap()
    );
    assert!(
        host.live_space_invitation(&rev_tok)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        host.space_invitation_info(&rev_tok)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        host.accept_space_invitation(&rev_tok, alice.id).await,
        Err(HostError::Invitation(_))
    ));

    let (_accepted, joined) = host
        .accept_space_invitation(&inv_tok, alice.id)
        .await
        .unwrap();
    assert!(joined);
    assert_eq!(
        host.space_invitation_used_by(&inv_tok).await.unwrap(),
        Some(alice.id)
    );
    assert_eq!(
        host.space_invitation_info(&inv_tok).await.unwrap(),
        Some((main_space.id, owner.id, inv.expires_at, true))
    );
    assert!(
        host.live_space_invitation(&inv_tok)
            .await
            .unwrap()
            .is_none()
    );

    let summaries = host.list_space_invitations(main_space.id).await.unwrap();
    assert!(matches!(
        summaries
            .iter()
            .find(|s| s.id == reg_inv.id)
            .unwrap()
            .status,
        SpaceInvitationStatus::Pending
    ));
    assert!(matches!(
        summaries.iter().find(|s| s.id == inv.id).unwrap().status,
        SpaceInvitationStatus::Used
    ));
    assert!(matches!(
        summaries
            .iter()
            .find(|s| s.id == exp_inv.id)
            .unwrap()
            .status,
        SpaceInvitationStatus::Expired
    ));
    assert!(matches!(
        summaries
            .iter()
            .find(|s| s.id == rev_inv.id)
            .unwrap()
            .status,
        SpaceInvitationStatus::Revoked
    ));

    // spaces_for_owner vs spaces_for_account reflect ownership vs membership.
    assert_eq!(
        host.spaces_for_owner(owner.id)
            .await
            .unwrap()
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![main_space.id]
    );
    assert_eq!(
        host.spaces_for_owner(alice.id)
            .await
            .unwrap()
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![alice_space.id]
    );
    let alice_spaces: Vec<Id> = host
        .spaces_for_account(alice.id)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(alice_spaces.len(), 2);
    assert!(alice_spaces.contains(&alice_space.id));
    assert!(alice_spaces.contains(&main_space.id));

    // Failed register_space_account rolls back every write and keeps its email code.
    let reg_purpose = space_invitation_code_purpose(reg_inv.id);
    let newmember_email = unique_email("newmember");
    let reg_code = host
        .create_email_code(&reg_purpose, &newmember_email, Duration::from_secs(60))
        .await
        .unwrap();
    let collide_token = unique_token();
    host.create_session(owner.id, "browser", "Collide", &collide_token)
        .await
        .unwrap();
    assert!(
        host.register_space_account(
            &reg_tok,
            &newmember_email,
            "New Member",
            "pw-hash",
            &collide_token,
            Some(&reg_code),
            true,
            None,
        )
        .await
        .is_err()
    );
    assert!(
        host.account_by_email(&newmember_email)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !host
            .space_invitation_info(&reg_tok)
            .await
            .unwrap()
            .unwrap()
            .3
    );
    assert!(
        host.check_email_code(&reg_purpose, &newmember_email, &reg_code)
            .await
            .unwrap(),
        "rolled-back registration must preserve its email code"
    );
    let register_token = unique_token();
    let (reg_acct, reg_sess, reg_space) = host
        .register_space_account(
            &reg_tok,
            &newmember_email,
            "New Member",
            "pw-hash",
            &register_token,
            Some(&reg_code),
            true,
            None,
        )
        .await
        .unwrap();
    assert_eq!(reg_space, main_space.id);
    assert_eq!(reg_acct.space_quota, 0);
    assert!(reg_acct.email_verified);
    assert_eq!(reg_sess.kind, "space-invitation");
    assert_eq!(
        host.space_membership(main_space.id, reg_acct.id)
            .await
            .unwrap()
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        host.space_invitation_used_by(&reg_tok).await.unwrap(),
        Some(reg_acct.id)
    );
    assert!(
        !host
            .check_email_code(&reg_purpose, &newmember_email, &reg_code)
            .await
            .unwrap()
    );

    // Local Space invitation registration creates a username-only Account and Membership.
    let (local_tok, _) = host
        .create_space_invitation(
            owner.id,
            main_space.id,
            Duration::from_secs(60),
            None,
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();
    let colleague_login = format!("Colleague-{suffix}");
    let colleague_username = format!("colleague-{suffix}");
    let (colleague, local_sess, joined_space) = host
        .register_local_space_account(
            &local_tok,
            &colleague_login,
            "Colleague",
            "hash",
            &unique_token(),
        )
        .await
        .unwrap();
    assert_eq!(joined_space, main_space.id);
    assert_eq!(colleague.email, None);
    assert_eq!(
        colleague.username.as_deref(),
        Some(colleague_username.as_str())
    );
    assert_eq!(local_sess.kind, "space-invitation");
    assert_eq!(local_sess.name, "Space invitation");
    let (dup_local_tok, _) = host
        .create_space_invitation(
            owner.id,
            main_space.id,
            Duration::from_secs(60),
            None,
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();
    assert!(matches!(
        host.register_local_space_account(
            &dup_local_tok,
            &colleague_login.to_ascii_uppercase(),
            "Dup",
            "hash",
            &unique_token(),
        )
        .await,
        Err(HostError::UsernameTaken)
    ));

    // 4. Memberships, disabled-but-present check, removal, and pending cleanup tracking.
    assert_eq!(
        host.space_membership(main_space.id, owner.id)
            .await
            .unwrap()
            .as_deref(),
        Some("owner")
    );
    host.set_account_status(colleague.id, "disabled")
        .await
        .unwrap();
    assert!(
        host.space_member_present(main_space.id, colleague.id)
            .await
            .unwrap()
    );
    assert!(
        !host
            .space_member_active(main_space.id, colleague.id)
            .await
            .unwrap()
    );

    assert!(matches!(
        host.remove_space_member(main_space.id, owner.id).await,
        Err(HostError::SpaceOwnerCannotLeave)
    ));
    let alice_sess = host
        .create_session(alice.id, "browser", "Alice", &unique_token())
        .await
        .unwrap();
    host.issue_space_session(main_space.id, alice.id, alice_sess.id)
        .await
        .unwrap();
    let removed = host
        .remove_space_member(main_space.id, alice.id)
        .await
        .unwrap();
    assert!(!removed.cleaned);
    assert_eq!(removed.host_sessions, vec![alice_sess.id]);
    assert!(matches!(
        host.remove_space_member(main_space.id, alice.id).await,
        Err(HostError::SpaceNotFound)
    ));
    assert!(
        !host
            .space_member_present(main_space.id, alice.id)
            .await
            .unwrap()
    );
    assert_eq!(
        host.space_membership(main_space.id, alice.id)
            .await
            .unwrap(),
        None
    );
    assert!(
        host.space_membership_exists(main_space.id, alice.id)
            .await
            .unwrap()
    );
    assert!(
        !host
            .space_membership_exists(main_space.id, Id::new())
            .await
            .unwrap()
    );
    assert_eq!(
        host.pending_member_cleanup_generation(main_space.id, alice.id)
            .await
            .unwrap(),
        Some(removed.generation)
    );
    assert!(
        host.spaces_with_pending_member_cleanups()
            .await
            .unwrap()
            .contains(&main_space.id)
    );
    host.complete_space_member_cleanup(main_space.id, alice.id)
        .await
        .unwrap();
    assert_eq!(
        host.pending_member_cleanup_generation(main_space.id, alice.id)
            .await
            .unwrap(),
        None
    );
    assert!(
        !host
            .spaces_with_pending_member_cleanups()
            .await
            .unwrap()
            .contains(&main_space.id)
    );
    fixture.finish().await;
}

async fn received_direct_invitations_are_recipient_scoped_and_one_use<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    let owner_email = unique_email("owner");
    let member_email = unique_email("member");
    let invitee_email = unique_email("invitee");
    let outsider_email = unique_email("outsider");
    let direct_address = unique_address("direct-space");
    let owner = host
        .create_account(&owner_email, "Owner", "hash", true, 5)
        .await
        .unwrap();
    let member = host
        .create_account(&member_email, "Member", "hash", false, 1)
        .await
        .unwrap();
    let invitee = host
        .create_account(&invitee_email, "Invitee", "hash", false, 1)
        .await
        .unwrap();
    let outsider = host
        .create_account(&outsider_email, "Outsider", "hash", false, 1)
        .await
        .unwrap();
    let space = host
        .reserve_space(Id::new(), &direct_address, "Direct", owner.id, 5, None)
        .await
        .unwrap();
    host.activate_space(space.id).await.unwrap();
    let now = Timestamp::now().as_microseconds();

    // 1. Creation: one live direct invitation per recipient, idempotent by id.
    assert!(matches!(
        host.create_direct_space_invitation(
            member.id,
            space.id,
            Duration::from_secs(60),
            None,
            &invitee_email,
            None,
        )
        .await,
        Err(HostError::Invitation("the Space is no longer available"))
    ));
    let request_id = Id::new();
    let invitation = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(60),
            Some("hello"),
            &invitee_email,
            Some(request_id),
        )
        .await
        .unwrap();
    assert_eq!(invitation.id, request_id);
    assert_eq!(invitation.kind, SpaceInvitationKind::Direct);
    assert_eq!(
        invitation.recipient.as_deref(),
        Some(invitee_email.as_str())
    );
    assert_eq!(invitation.max_uses, 1);
    assert_eq!(invitation.use_count, 0);
    let replay = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(60),
            Some("hello"),
            &invitee_email,
            Some(request_id),
        )
        .await
        .unwrap();
    assert_eq!(replay.id, invitation.id);
    assert!(matches!(
        host.create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(60),
            Some("hello"),
            &outsider_email,
            Some(request_id),
        )
        .await,
        Err(HostError::Invitation(
            "the request_id was used for a different invitation"
        ))
    ));
    assert!(matches!(
        host.create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(60),
            None,
            &invitee_email,
            None,
        )
        .await,
        Err(HostError::InvitationAlreadyPending)
    ));

    // 2. The inbox is recipient-scoped and joins the Space and inviter.
    let received = host
        .received_space_invitations(&invitee_email, now)
        .await
        .unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].invitation.id, invitation.id);
    assert_eq!(received[0].space_name, "Direct");
    assert_eq!(received[0].space_address, direct_address);
    assert_eq!(received[0].inviter, "Owner");
    assert_eq!(
        host.count_received_space_invitations(&invitee_email, now)
            .await
            .unwrap(),
        1
    );
    assert!(
        host.received_space_invitations(&outsider_email, now)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        host.count_received_space_invitations(&outsider_email, now)
            .await
            .unwrap(),
        0
    );

    // 3. Accepting is scoped to the named recipient and consumable once.
    assert!(matches!(
        host.accept_received_space_invitation(invitation.id, outsider.id, &outsider_email)
            .await,
        Err(HostError::Invitation(
            "the invitation is not valid or has expired"
        ))
    ));
    let (accepted, inserted) = host
        .accept_received_space_invitation(invitation.id, invitee.id, &invitee_email)
        .await
        .unwrap();
    assert!(inserted);
    assert_eq!(accepted.used_by, Some(invitee.id));
    assert_eq!(accepted.use_count, 1);
    assert_eq!(
        host.space_membership(space.id, invitee.id)
            .await
            .unwrap()
            .as_deref(),
        Some("member")
    );
    let (replayed, inserted) = host
        .accept_received_space_invitation(invitation.id, invitee.id, &invitee_email)
        .await
        .unwrap();
    assert!(!inserted);
    assert_eq!(replayed.used_by, Some(invitee.id));
    assert!(matches!(
        host.accept_received_space_invitation(invitation.id, member.id, &invitee_email)
            .await,
        Err(HostError::InvitationNotPending)
    ));
    assert_eq!(
        host.count_received_space_invitations(&invitee_email, now)
            .await
            .unwrap(),
        0
    );

    // 4. Declining hides the invitation and is idempotent.
    let declined = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(60),
            None,
            &outsider_email,
            None,
        )
        .await
        .unwrap();
    host.decline_received_space_invitation(declined.id, outsider.id, &outsider_email)
        .await
        .unwrap();
    host.decline_received_space_invitation(declined.id, outsider.id, &outsider_email)
        .await
        .unwrap();
    assert!(
        host.received_space_invitations(&outsider_email, now)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        host.decline_received_space_invitation(declined.id, invitee.id, &invitee_email)
            .await,
        Err(HostError::Invitation(
            "the invitation is not valid or has expired"
        ))
    ));
    let summaries = host.list_space_invitations(space.id).await.unwrap();
    let declined_summary = summaries
        .iter()
        .find(|summary| summary.id == declined.id)
        .expect("the declined invitation");
    assert_eq!(declined_summary.status, SpaceInvitationStatus::Declined);
    assert_eq!(declined_summary.kind, SpaceInvitationKind::Direct);
    assert!(declined_summary.declined_at.is_some());
    assert!(matches!(
        host.revoke_space_invitation(space.id, declined.id).await,
        Err(HostError::InvitationNotPending)
    ));
    let still_declined = host
        .list_space_invitations(space.id)
        .await
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == declined.id)
        .expect("the declined invitation");
    assert_eq!(still_declined.status, SpaceInvitationStatus::Declined);
    assert!(still_declined.revoked_at.is_none());
    let used_summary = summaries
        .iter()
        .find(|summary| summary.id == invitation.id)
        .expect("the used invitation");
    assert_eq!(used_summary.status, SpaceInvitationStatus::Used);

    // 5. Direct invitations never redeem through the link paths, and an
    // expired one is no longer pending.
    assert!(matches!(
        host.accept_space_invitation_by_id(declined.id, outsider.id)
            .await,
        Err(HostError::Invitation(_))
    ));
    let expired = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::ZERO,
            None,
            &outsider_email,
            None,
        )
        .await
        .unwrap();
    assert!(!expired.is_exhausted());
    let after_expiry = Timestamp::now().as_microseconds();
    assert!(
        host.received_space_invitations(&outsider_email, after_expiry)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        host.accept_received_space_invitation(expired.id, outsider.id, &outsider_email)
            .await,
        Err(HostError::InvitationNotPending)
    ));
    assert!(matches!(
        host.decline_received_space_invitation(expired.id, outsider.id, &outsider_email)
            .await,
        Err(HostError::InvitationNotPending)
    ));
    fixture.finish().await;
}

async fn direct_invitations_enforce_active_state_and_per_space_limits<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    let owner_email = unique_email("owner");
    let invitee_email = unique_email("invitee");
    let disabled_email = unique_email("disabled");
    let pending_email = unique_email("pending");
    let another_email = unique_email("another");
    let member_email = unique_email("member");
    let local_username = unique_username("localuser");
    let future_email = unique_email("future");
    let limit_over_email = unique_email("limit-over");
    let direct_state_address = unique_address("direct-state");
    let member_space_address = unique_address("member-space");
    let limit_space_address = unique_address("limit-space");
    let other_limit_address = unique_address("other-limit");
    let owner = host
        .create_account(&owner_email, "Owner", "hash", true, 5)
        .await
        .unwrap();
    let invitee = host
        .create_account(&invitee_email, "Invitee", "hash", false, 1)
        .await
        .unwrap();
    let disabled = host
        .create_account(&disabled_email, "Disabled", "hash", false, 1)
        .await
        .unwrap();
    let space = host
        .reserve_space(
            Id::new(),
            &direct_state_address,
            "Direct State",
            owner.id,
            5,
            None,
        )
        .await
        .unwrap();
    host.activate_space(space.id).await.unwrap();

    // An inactive Account cannot accept or decline.
    let disabled_invitation = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &disabled_email,
            None,
        )
        .await
        .unwrap();
    host.set_account_status(disabled.id, "disabled")
        .await
        .unwrap();
    assert!(matches!(
        host.accept_received_space_invitation(disabled_invitation.id, disabled.id, &disabled_email)
            .await,
        Err(HostError::Invitation("the Account is no longer available"))
    ));
    assert!(matches!(
        host.decline_received_space_invitation(
            disabled_invitation.id,
            disabled.id,
            &disabled_email
        )
        .await,
        Err(HostError::Invitation("the Account is no longer available"))
    ));
    let untouched = host
        .space_invitation_by_id(disabled_invitation.id)
        .await
        .unwrap()
        .unwrap();
    assert!(untouched.used_at.is_none());
    assert!(untouched.declined_at.is_none());
    assert_eq!(
        host.space_membership(space.id, disabled.id).await.unwrap(),
        None
    );

    // A Member who left cannot replay the used direct invitation identifier.
    let invitation = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &invitee_email,
            None,
        )
        .await
        .unwrap();
    let (accepted, inserted) = host
        .accept_received_space_invitation(invitation.id, invitee.id, &invitee_email)
        .await
        .unwrap();
    assert!(inserted);
    assert_eq!(accepted.used_by, Some(invitee.id));
    host.leave_space(space.id, invitee.id).await.unwrap();
    assert!(matches!(
        host.accept_received_space_invitation(invitation.id, invitee.id, &invitee_email)
            .await,
        Err(HostError::InvitationNotPending)
    ));

    // A disabled Space refuses new direct invitations and declines.
    let pending = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &pending_email,
            None,
        )
        .await
        .unwrap();
    assert!(
        host.set_space_status(space.id, SpaceStatus::Disabled)
            .await
            .unwrap()
    );
    assert!(matches!(
        host.create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &another_email,
            None,
        )
        .await,
        Err(HostError::Invitation("the Space is no longer available"))
    ));
    assert!(matches!(
        host.decline_received_space_invitation(pending.id, invitee.id, &pending_email)
            .await,
        Err(HostError::Invitation("no such Space"))
    ));

    // The anti-enumeration Member check runs in the creating transaction.
    let member = host
        .create_account(&member_email, "Member", "hash", false, 1)
        .await
        .unwrap();
    let local = host
        .create_local_account(&local_username, "Local User", "hash", false, 1)
        .await
        .unwrap();
    let member_space = host
        .reserve_space(
            Id::new(),
            &member_space_address,
            "Member Space",
            owner.id,
            5,
            None,
        )
        .await
        .unwrap();
    host.activate_space(member_space.id).await.unwrap();
    host.ensure_space_member(member_space.id, member.id, "member")
        .await
        .unwrap();
    host.ensure_space_member(member_space.id, local.id, "member")
        .await
        .unwrap();
    for recipient in [
        member_email.as_str(),
        local_username.as_str(),
        owner_email.as_str(),
    ] {
        assert!(
            matches!(
                host.create_direct_space_invitation(
                    owner.id,
                    member_space.id,
                    Duration::from_secs(3600),
                    None,
                    recipient,
                    None,
                )
                .await,
                Err(HostError::RecipientAlreadyMember)
            ),
            "{recipient} already belongs to the Space"
        );
    }
    let request_id = Id::new();
    let replayable = host
        .create_direct_space_invitation(
            owner.id,
            member_space.id,
            Duration::from_secs(3600),
            Some("future"),
            &future_email,
            Some(request_id),
        )
        .await
        .unwrap();
    let future = host
        .create_account(&future_email, "Future", "hash", false, 1)
        .await
        .unwrap();
    host.ensure_space_member(member_space.id, future.id, "member")
        .await
        .unwrap();
    let replayed = host
        .create_direct_space_invitation(
            owner.id,
            member_space.id,
            Duration::from_secs(3600),
            Some("future"),
            &future_email,
            Some(request_id),
        )
        .await
        .unwrap();
    assert_eq!(replayed.id, replayable.id);
    assert!(matches!(
        host.create_direct_space_invitation(
            owner.id,
            member_space.id,
            Duration::from_secs(3600),
            None,
            &future_email,
            None,
        )
        .await,
        Err(HostError::RecipientAlreadyMember)
    ));

    // Pending direct invitations have a per-Space cap.
    let limit_space = host
        .reserve_space(
            Id::new(),
            &limit_space_address,
            "Limit Space",
            owner.id,
            5,
            None,
        )
        .await
        .unwrap();
    host.activate_space(limit_space.id).await.unwrap();
    for index in 0..neha_host::store::MAX_PENDING_DIRECT_INVITATIONS {
        host.create_direct_space_invitation(
            owner.id,
            limit_space.id,
            Duration::from_secs(3600),
            None,
            &format!("limit-{index}-{}@example.com", unique_suffix()),
            None,
        )
        .await
        .unwrap();
    }
    assert!(matches!(
        host.create_direct_space_invitation(
            owner.id,
            limit_space.id,
            Duration::from_secs(3600),
            None,
            &limit_over_email,
            None,
        )
        .await,
        Err(HostError::InvitationLimitReached)
    ));
    let other_space = host
        .reserve_space(Id::new(), &other_limit_address, "Other", owner.id, 5, None)
        .await
        .unwrap();
    host.activate_space(other_space.id).await.unwrap();
    host.create_direct_space_invitation(
        owner.id,
        other_space.id,
        Duration::from_secs(3600),
        None,
        &limit_over_email,
        None,
    )
    .await
    .expect("the cap is per Space");
    fixture.finish().await;
}

async fn received_direct_invitations_filter_member_state_and_token_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    let owner_email = unique_email("owner");
    let member_email = unique_email("member");
    let leaver_email = unique_email("leaver");
    let token_email = unique_email("token");
    let inbox_address = unique_address("inbox-filter");
    let owner = host
        .create_account(&owner_email, "Owner", "hash", true, 5)
        .await
        .unwrap();
    let member = host
        .create_account(&member_email, "Member", "hash", false, 1)
        .await
        .unwrap();
    let leaver = host
        .create_account(&leaver_email, "Leaver", "hash", false, 1)
        .await
        .unwrap();
    let space = host
        .reserve_space(Id::new(), &inbox_address, "Inbox Filter", owner.id, 5, None)
        .await
        .unwrap();
    host.activate_space(space.id).await.unwrap();
    let now = Timestamp::now().as_microseconds();

    // A recipient who is an active Member no longer sees the direct invitation.
    let member_invitation = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &member_email,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        host.count_received_space_invitations(&member_email, now)
            .await
            .unwrap(),
        1
    );
    host.ensure_space_member(space.id, member.id, "member")
        .await
        .unwrap();
    assert!(
        host.received_space_invitations(&member_email, now)
            .await
            .unwrap()
            .is_empty(),
        "an active Member must not see a pending invitation: {}",
        member_invitation.id
    );
    assert_eq!(
        host.count_received_space_invitations(&member_email, now)
            .await
            .unwrap(),
        0
    );

    // A recipient whose Membership ended after the invitation was made does
    // not see it either.
    let _leaver_invitation = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &leaver_email,
            None,
        )
        .await
        .unwrap();
    host.ensure_space_member(space.id, leaver.id, "member")
        .await
        .unwrap();
    host.leave_space(space.id, leaver.id).await.unwrap();
    assert!(
        host.received_space_invitations(&leaver_email, now)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        host.count_received_space_invitations(&leaver_email, now)
            .await
            .unwrap(),
        0
    );

    // A bearer-token invitation never appears in a recipient's inbox, even
    // when its recipient identifier was written.
    let direct = host
        .create_direct_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            &token_email,
            None,
        )
        .await
        .unwrap();
    let (_token, link) = host
        .create_space_invitation(
            owner.id,
            space.id,
            Duration::from_secs(3600),
            None,
            1,
            None,
            None,
            &[9; 32],
        )
        .await
        .unwrap();
    host.set_space_invitation_recipient_for_test(link.id, &token_email)
        .await
        .unwrap();
    let received = host
        .received_space_invitations(&token_email, now)
        .await
        .unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].invitation.id, direct.id);
    assert_eq!(
        host.count_received_space_invitations(&token_email, now)
            .await
            .unwrap(),
        1
    );
    fixture.finish().await;
}

async fn spaces_carry_their_compute_pool_without_leaking_it<F: ContractFixture>() {
    let fixture = F::open().await;
    let host = &fixture.host;
    let owner_email = unique_email("pool-owner");
    let suffix = unique_suffix();
    let pool_a = format!("pool-a-{suffix}");
    let pool_b = format!("pool-b-{suffix}");
    let default_address = unique_address("default-pool");
    let pool_space_address = unique_address("pool-space");
    let pool_b_address = unique_address("pool-b-space");
    let bad_pool_address = unique_address("bad-pool");
    let owner = host
        .create_account(&owner_email, "Pool Owner", "hash", false, 4)
        .await
        .unwrap();
    let default_space = host
        .insert_space(Id::new(), &default_address, "Default Pool", owner.id)
        .await
        .unwrap();
    assert_eq!(default_space.compute_pool, "default");
    let pool_space = host
        .reserve_space_in_pool(
            Id::new(),
            &pool_space_address,
            "Pool Space",
            owner.id,
            4,
            None,
            &pool_a,
        )
        .await
        .unwrap();
    assert_eq!(pool_space.compute_pool, pool_a);
    let inserted = host
        .insert_space_in_pool(Id::new(), &pool_b_address, "Pool B", owner.id, &pool_b)
        .await
        .unwrap();
    assert_eq!(inserted.compute_pool, pool_b);

    assert_eq!(
        host.space(inserted.id).await.unwrap().unwrap().compute_pool,
        pool_b
    );
    assert_eq!(
        host.space_by_address(&pool_space_address)
            .await
            .unwrap()
            .unwrap()
            .compute_pool,
        pool_a
    );
    assert_eq!(
        host.spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .into_iter()
            .find(|space| space.id == inserted.id)
            .unwrap()
            .compute_pool,
        pool_b
    );
    for space in [default_space.id, pool_space.id, inserted.id] {
        host.activate_space(space).await.unwrap();
    }
    let listed: Vec<(Id, String)> = host
        .spaces_for_account(owner.id)
        .await
        .unwrap()
        .into_iter()
        .map(|space| (space.id, space.compute_pool))
        .collect();
    assert!(listed.contains(&(pool_space.id, pool_a.clone())));
    assert!(listed.contains(&(inserted.id, pool_b.clone())));

    for invalid in ["", "Upper", "-leading", "has space", &"a".repeat(33)] {
        assert!(matches!(
            host.insert_space_in_pool(Id::new(), &bad_pool_address, "Bad", owner.id, invalid)
                .await,
            Err(HostError::Invalid(_))
        ));
        assert!(matches!(
            host.reserve_space_in_pool(
                Id::new(),
                &bad_pool_address,
                "Bad",
                owner.id,
                4,
                None,
                invalid
            )
            .await,
            Err(HostError::Invalid(_))
        ));
    }
    assert!(
        host.space_by_address(&bad_pool_address)
            .await
            .unwrap()
            .is_none()
    );

    let json = serde_json::to_value(&pool_space).unwrap();
    assert!(
        json.get("compute_pool").is_none(),
        "the public Space JSON must not leak its compute pool: {json}"
    );
    let decoded: neha_host::HostSpace = serde_json::from_value(json).unwrap();
    assert_eq!(
        decoded.compute_pool, "default",
        "a payload without compute_pool decodes as the default pool"
    );

    for valid in ["a", "0", "pool-1", &"a".repeat(32)] {
        assert!(valid_compute_pool(valid), "{valid}");
    }
    for invalid in ["", "A", "-a", "a_b", "a.b", &"a".repeat(33)] {
        assert!(!valid_compute_pool(invalid), "{invalid}");
    }
    fixture.finish().await;
}

macro_rules! contract_test {
    ($fixture:ty, $name:ident) => {
        #[tokio::test]
        async fn $name() {
            if let Some(reason) = <$fixture as super::ContractFixture>::skip_reason() {
                eprintln!("skipping contract: {reason}");
                return;
            }
            super::$name::<$fixture>().await;
        }
    };
}

mod sqlite {
    contract_test!(
        super::SqliteFixture,
        hosting_enforces_accounts_memberships_quota_and_retention
    );
    contract_test!(
        super::SqliteFixture,
        host_provider_and_model_default_updates_are_atomic_and_preserve_config
    );
    contract_test!(
        super::SqliteFixture,
        security_passkey_authenticator_and_device_login_contract
    );
    contract_test!(
        super::SqliteFixture,
        compute_and_deployment_billing_contract
    );
    contract_test!(
        super::SqliteFixture,
        operator_claim_invitations_and_email_lifecycle_contract
    );
    contract_test!(
        super::SqliteFixture,
        sessions_handoffs_and_offline_recovery_contract
    );
    contract_test!(
        super::SqliteFixture,
        spaces_invitations_and_memberships_contract
    );
    contract_test!(
        super::SqliteFixture,
        received_direct_invitations_are_recipient_scoped_and_one_use
    );
    contract_test!(
        super::SqliteFixture,
        direct_invitations_enforce_active_state_and_per_space_limits
    );
    contract_test!(
        super::SqliteFixture,
        received_direct_invitations_filter_member_state_and_token_rows
    );
    contract_test!(
        super::SqliteFixture,
        spaces_carry_their_compute_pool_without_leaking_it
    );
}

#[cfg(feature = "postgres")]
mod postgres {
    // Deployment-global/singleton tests keep an isolated schema so first-Operator
    // claims, the deployment config row, and global listings stay deterministic.
    contract_test!(
        super::PostgresIsolatedFixture,
        hosting_enforces_accounts_memberships_quota_and_retention
    );
    contract_test!(
        super::PostgresIsolatedFixture,
        host_provider_and_model_default_updates_are_atomic_and_preserve_config
    );
    contract_test!(
        super::PostgresIsolatedFixture,
        compute_and_deployment_billing_contract
    );
    contract_test!(
        super::PostgresIsolatedFixture,
        operator_claim_invitations_and_email_lifecycle_contract
    );
    contract_test!(
        super::PostgresIsolatedFixture,
        spaces_invitations_and_memberships_contract
    );
    // Row-isolated tests share the deterministic read-only Host schema.
    contract_test!(
        super::PostgresFixture,
        security_passkey_authenticator_and_device_login_contract
    );
    contract_test!(
        super::PostgresFixture,
        sessions_handoffs_and_offline_recovery_contract
    );
    contract_test!(
        super::PostgresFixture,
        received_direct_invitations_are_recipient_scoped_and_one_use
    );
    contract_test!(
        super::PostgresFixture,
        direct_invitations_enforce_active_state_and_per_space_limits
    );
    contract_test!(
        super::PostgresFixture,
        received_direct_invitations_filter_member_state_and_token_rows
    );
    contract_test!(
        super::PostgresFixture,
        spaces_carry_their_compute_pool_without_leaking_it
    );
}
