//! Backend-neutral Control Plane security storage contract.

use neha::id::Id;

use super::{DeviceLoginState, HostError, HostStore, SpaceStatus};

fn unique_suffix() -> String {
    let id = Id::new().to_string();
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    hex[hex.len() - 12..].to_owned()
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

fn unique_bytes(prefix: &str) -> Vec<u8> {
    format!("{prefix}-{}", unique_suffix()).into_bytes()
}

/// Exercises passkey storage, live Session counts, and revocation atomically.
pub async fn passkey_contract(store: &HostStore) {
    let account = store
        .create_local_account(&unique_username("alice"), "Alice", "hash", false, 2)
        .await
        .expect("the Account");
    let other = store
        .create_local_account(&unique_username("bob"), "Bob", "hash", false, 1)
        .await
        .expect("another Account");
    let other_token = unique_token();
    let other_session = store
        .create_session(other.id, "browser", "Other", &other_token)
        .await
        .expect("the other Session");
    let session_token = unique_token();
    let session = store
        .create_session(account.id, "browser", "Web", &session_token)
        .await
        .expect("the authorizing Session");
    let credential = unique_bytes("credential");
    let stored = store
        .add_passkey(account.id, session.id, &credential, "{}", Some(" Phone "))
        .await
        .expect("the passkey");
    assert_eq!(stored.name.as_deref(), Some(" Phone "));
    assert_eq!(store.passkeys(account.id).await.expect("passkeys").len(), 1);
    assert!(
        !store
            .rename_passkey(other.id, other_session.id, &credential, Some("Other"))
            .await
            .expect("another Account cannot rename it")
    );
    assert!(
        store
            .rename_passkey(account.id, session.id, &credential, Some("Work phone"))
            .await
            .expect("rename")
    );
    let signed_in_token = unique_token();
    let signed_in = store
        .finish_passkey_sign_in(
            account.id,
            &credential,
            "browser",
            "Web",
            &signed_in_token,
            Box::new(|_| Ok(None)),
        )
        .await
        .expect("the passkey Session");
    assert_eq!(signed_in.passkey_id, Some(credential.clone()));
    let space_id = Id::new();
    let space_address = unique_address("security");
    store
        .reserve_space(space_id, &space_address, "Security", account.id, 2, None)
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("activate the Space");
    store
        .issue_space_session(space_id, account.id, signed_in.id)
        .await
        .expect("the derived Space Session");
    let views = store
        .passkey_views(account.id, signed_in.id)
        .await
        .expect("passkey views");
    assert_eq!(views.len(), 1);
    assert!(views[0].current_session);
    assert_eq!(views[0].session_count, 1);
    assert_eq!(views[0].name.as_deref(), Some("Work phone"));

    let revoked = store
        .remove_passkey(account.id, &credential)
        .await
        .expect("remove the passkey")
        .expect("the passkey existed");
    assert_eq!(revoked.sessions, vec![signed_in.id]);
    assert_eq!(revoked.account_id, account.id);
    assert_eq!(revoked.credentials, vec![(space_id, signed_in.id)]);
    assert!(
        store
            .passkeys(account.id)
            .await
            .expect("passkeys")
            .is_empty()
    );
    assert!(
        store
            .authenticate(&signed_in_token)
            .await
            .expect("authentication")
            .is_none()
    );
}

/// Exercises the single-query Space credential resolution against the
/// step-by-step reads it replaces, on every Host backend.
pub async fn space_session_full_contract(store: &HostStore) {
    let owner = store
        .create_local_account(&unique_username("full-owner"), "Owner", "hash", false, 2)
        .await
        .expect("the Owner Account");
    let member = store
        .create_local_account(&unique_username("full-member"), "Member", "hash", false, 2)
        .await
        .expect("the Member Account");
    let token = unique_token();
    let session = store
        .create_session(member.id, "browser", "Web", &token)
        .await
        .expect("the Host Session");
    let space_id = Id::new();
    let address = unique_address("full");
    store
        .insert_space(space_id, &address, "Full Space", owner.id)
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("an active Space");
    assert!(
        store
            .add_space_member(space_id, member.id)
            .await
            .expect("the Membership")
    );
    let space_token = store
        .issue_space_session(space_id, member.id, session.id)
        .await
        .expect("the Space credential");
    let token_hash = super::hash_token(&space_token);

    // The one JOIN must agree with every read it replaces.
    let full = store
        .resolve_space_session_full(space_id, &token_hash)
        .await
        .expect("full resolution")
        .expect("a live Space credential");
    let native = store
        .resolve_host_session_full(space_id, &token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(native.role, "member");
    assert_eq!(native.session.id, session.id);
    assert_eq!(native.account.id, member.id);
    assert!(
        store
            .resolve_host_session_full(space_id, &token_hash)
            .await
            .unwrap()
            .is_none()
    );
    let stepwise = store
        .resolve_space_session(space_id, &space_token)
        .await
        .expect("Space session read")
        .expect("the Space session row");
    assert_eq!(stepwise.space_id, space_id);
    assert_eq!(stepwise.account_id, member.id);
    assert_eq!(stepwise.host_session_id, session.id);
    assert!(
        store
            .session_active(stepwise.host_session_id)
            .await
            .expect("the root Session is live")
    );
    let live_space = store
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the active Space");
    assert_eq!(live_space.status, SpaceStatus::Active);
    assert!(live_space.deleted_at.is_none());
    assert!(
        store
            .space_membership(space_id, stepwise.account_id)
            .await
            .expect("the Membership")
            .is_some()
    );
    let live_account = store
        .account(stepwise.account_id)
        .await
        .expect("the Account row")
        .expect("the Account");
    assert_eq!(live_account.status, "active");
    let live_session = store
        .sessions_for(stepwise.account_id)
        .await
        .expect("the Account's Sessions")
        .into_iter()
        .find(|candidate| candidate.id == stepwise.host_session_id)
        .expect("the root Session among the live Sessions");
    assert_eq!(full.account.id, live_account.id);
    assert_eq!(full.account.display_name, live_account.display_name);
    assert_eq!(full.account.status, live_account.status);
    assert_eq!(full.session.id, live_session.id);
    assert_eq!(full.session.account_id, member.id);
    assert_eq!(full.session.kind, live_session.kind);
    assert_eq!(full.session.name, live_session.name);
    assert_eq!(full.session.created_at, live_session.created_at);
    assert_eq!(full.session.last_seen, live_session.last_seen);
    assert_eq!(
        store
            .space_session_account(space_id, stepwise.host_session_id)
            .await
            .expect("the per-request Space check"),
        Some(member.id)
    );

    // Every failing liveness dimension fails closed.
    assert!(
        store
            .resolve_space_session_full(Id::new(), &token_hash)
            .await
            .expect("another Space")
            .is_none(),
        "a Space credential only resolves inside its own Space"
    );
    assert!(
        store
            .resolve_space_session_full(space_id, &unique_token())
            .await
            .expect("an unknown token")
            .is_none(),
        "an unknown token resolves nothing"
    );
    assert!(
        store
            .resolve_space_session_full(space_id, &token)
            .await
            .expect("a root Session token")
            .is_none(),
        "a root Session token is not a Space credential"
    );

    // A disabled Space stops admitting its credentials, and restoring it
    // admits the still-live credential again.
    assert!(
        store
            .set_space_status(space_id, SpaceStatus::Disabled)
            .await
            .expect("disable")
    );
    assert!(
        store
            .resolve_space_session_full(space_id, &token_hash)
            .await
            .expect("disabled Space")
            .is_none()
    );
    assert!(
        store
            .resolve_host_session_full(space_id, &token)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .set_space_status(space_id, SpaceStatus::Active)
            .await
            .expect("enable")
    );
    assert!(
        store
            .resolve_space_session_full(space_id, &token_hash)
            .await
            .expect("restored Space")
            .is_some()
    );

    // Revoking the derived credential ends it immediately.
    store
        .revoke_space_session(space_id, session.id)
        .await
        .expect("revoke the Space credential");
    assert!(
        store
            .resolve_space_session_full(space_id, &token_hash)
            .await
            .expect("revoked credential")
            .is_none()
    );

    // A still-live Space credential fails closed after the Membership leaves
    // and after its root Session is revoked.
    let member_token = store
        .issue_space_session(space_id, member.id, session.id)
        .await
        .expect("a fresh Space credential");
    let member_hash = super::hash_token(&member_token);
    assert!(
        store
            .resolve_space_session_full(space_id, &member_hash)
            .await
            .expect("fresh credential")
            .is_some()
    );
    store
        .leave_space(space_id, member.id)
        .await
        .expect("the Member leaves");
    assert!(
        store
            .resolve_space_session_full(space_id, &member_hash)
            .await
            .expect("departed Member")
            .is_none(),
        "a departed Member's Space credential must not resolve"
    );
    assert!(
        store
            .resolve_host_session_full(space_id, &token)
            .await
            .unwrap()
            .is_none()
    );
    store
        .complete_space_member_cleanup(space_id, member.id)
        .await
        .expect("the Member cleanup completes");
    assert!(
        store
            .add_space_member(space_id, member.id)
            .await
            .expect("the Member returns")
    );
    let returned_token = store
        .issue_space_session(space_id, member.id, session.id)
        .await
        .expect("a returned Space credential");
    let returned_hash = super::hash_token(&returned_token);
    assert!(
        store
            .resolve_space_session_full(space_id, &returned_hash)
            .await
            .expect("returned credential")
            .is_some()
    );
    let _ = store
        .revoke_session(session.id)
        .await
        .expect("revoke the root Session");
    assert!(
        store
            .resolve_space_session_full(space_id, &returned_hash)
            .await
            .expect("revoked root Session")
            .is_none(),
        "a Space credential whose root Session ended must not resolve"
    );
}

/// Exercises sealed Authenticator storage and monotonic step consumption.
pub async fn authenticator_contract(store: &HostStore) {
    let account = store
        .create_local_account(&unique_username("totpuser"), "TOTP User", "hash", false, 1)
        .await
        .expect("the Account");
    let sealed = b"nonce-ciphertext-tag".to_vec();
    assert!(
        store
            .put_authenticator(account.id, &sealed, 1)
            .await
            .expect("store the seed")
    );
    assert!(
        !store
            .has_authenticator(account.id)
            .await
            .expect("not confirmed")
    );
    assert!(
        !store
            .put_authenticator(account.id, b"replacement", 1)
            .await
            .expect("a waiting seed is not rotated")
    );
    assert_eq!(
        store
            .authenticator(account.id)
            .await
            .expect("the waiting seed")
            .expect("the same row")
            .sealed_seed,
        sealed
    );
    assert!(
        !store
            .confirm_authenticator(account.id, b"different", 10, 2)
            .await
            .expect("a replaced seed is refused")
    );
    assert!(
        store
            .confirm_authenticator(account.id, &sealed, 10, 2)
            .await
            .expect("confirm the seed")
    );
    assert!(
        !store
            .confirm_authenticator(account.id, &sealed, 10, 3)
            .await
            .expect("one step confirms once")
    );
    assert!(
        store
            .has_authenticator(account.id)
            .await
            .expect("confirmed")
    );
    assert!(
        !store
            .put_authenticator(account.id, b"replacement", 4)
            .await
            .expect("a confirmed seed cannot be replaced")
    );
    let step_token = unique_token();
    let session = store
        .finish_authenticator_sign_in(
            account.id,
            "hash",
            &sealed,
            11,
            None,
            "cli",
            "Workstation",
            &step_token,
        )
        .await
        .expect("the second-step Session");
    assert_eq!(session.kind, "cli");
    assert!(matches!(
        store
            .finish_authenticator_sign_in(
                account.id,
                "hash",
                &sealed,
                11,
                None,
                "cli",
                "Workstation",
                &unique_token(),
            )
            .await,
        Err(HostError::InvalidCode)
    ));
    assert!(
        !store
            .remove_authenticator(account.id, Some(&sealed), Some(11))
            .await
            .expect("a consumed step cannot remove the seed")
    );
    assert!(
        store
            .remove_authenticator(account.id, Some(&sealed), Some(12))
            .await
            .expect("a fresh step removes the seed")
    );
    assert!(!store.has_authenticator(account.id).await.expect("removed"));
    store
        .put_authenticator(account.id, &sealed, 5)
        .await
        .expect("store another seed");
    assert!(
        store
            .remove_authenticator(account.id, None, None)
            .await
            .expect("an Operator reset removes the seed")
    );

    // A proof step advances the same monotonic acceptance point as sign-in.
    let stepped = store
        .create_local_account(&unique_username("stepped"), "Stepped", "hash", false, 1)
        .await
        .expect("an Account with steps");
    store
        .put_authenticator(stepped.id, &sealed, 1)
        .await
        .expect("a waiting seed");
    store
        .confirm_authenticator(stepped.id, &sealed, 10, 2)
        .await
        .expect("a confirmed seed");
    assert!(
        !store
            .consume_authenticator_step(stepped.id, &sealed, 10)
            .await
            .expect("the confirmation step is spent")
    );
    assert!(
        store
            .consume_authenticator_step(stepped.id, &sealed, 11)
            .await
            .expect("a fresh step is accepted")
    );
    assert!(
        !store
            .consume_authenticator_step(stepped.id, &sealed, 11)
            .await
            .expect("one step is accepted once")
    );
    assert!(
        !store
            .consume_authenticator_step(stepped.id, b"other-seed", 12)
            .await
            .expect("another seed never advances")
    );
}

/// Exercises the complete CLI device-code lifecycle and expiry.
pub async fn device_login_contract(store: &HostStore) {
    let account = store
        .create_local_account(
            &unique_username("deviceuser"),
            "Device User",
            "hash",
            false,
            1,
        )
        .await
        .expect("the Account");
    let now = neha::time::Timestamp::now().as_microseconds();
    let login_token = unique_token();
    let poll_secret = format!("poll-secret-{}", unique_suffix());
    let started = store
        .begin_device_login(
            now,
            "Workstation",
            &login_token,
            &super::hash_token(&poll_secret),
        )
        .await
        .expect("start the device login");
    let preview = store
        .preview_device_login(&started.code, now)
        .await
        .expect("preview")
        .expect("the pending code");
    assert_eq!(preview.client, "Workstation");
    assert!((899..=900).contains(&preview.expires_in));
    assert_eq!(
        store
            .poll_device_login(&started.device, &poll_secret, now)
            .await
            .expect("poll"),
        Some(DeviceLoginState::Pending)
    );
    assert_eq!(
        store
            .poll_device_login(&started.device, "wrong", now)
            .await
            .expect("wrong poll secret"),
        None
    );
    let approval = store
        .approve_device_login(&started.code, account.id, now)
        .await
        .expect("approve")
        .expect("the pending code");
    assert!(!approval.already_bound);
    assert_eq!(approval.account.id, account.id);
    let retried = store
        .approve_device_login(&started.code, account.id, now)
        .await
        .expect("retry approval")
        .expect("the same Account");
    assert!(retried.already_bound);
    assert_eq!(
        store
            .poll_device_login(&started.device, &poll_secret, now)
            .await
            .expect("approved poll"),
        Some(DeviceLoginState::Approved {
            account: account.clone(),
        })
    );
    let (authenticated, session) = store
        .authenticate(&login_token)
        .await
        .expect("the CLI token authenticates")
        .expect("the live CLI Session");
    assert_eq!(authenticated.id, account.id);
    assert_eq!(session.kind, "cli");
    assert_eq!(session.name, "Workstation");

    let denied = store
        .begin_device_login(
            now,
            "Denied",
            &unique_token(),
            &super::hash_token(&poll_secret),
        )
        .await
        .expect("start a denial");
    assert!(
        store
            .deny_device_login(&denied.code, now)
            .await
            .expect("deny")
    );
    assert_eq!(
        store
            .poll_device_login(&denied.device, &poll_secret, now)
            .await
            .expect("denied poll"),
        Some(DeviceLoginState::Denied)
    );
    assert!(
        !store
            .deny_device_login(&denied.code, now)
            .await
            .expect("no second denial")
    );

    let expired = store
        .begin_device_login(
            now,
            "Expired",
            &unique_token(),
            &super::hash_token(&poll_secret),
        )
        .await
        .expect("start an expiry");
    let later = now + 15 * 60 * 1_000_000;
    assert!(
        store
            .preview_device_login(&expired.code, later)
            .await
            .expect("expired preview")
            .is_none()
    );
    assert!(
        store
            .poll_device_login(&expired.device, &poll_secret, later)
            .await
            .expect("expired poll")
            .is_none()
    );
    assert!(
        store
            .approve_device_login(&expired.code, account.id, later)
            .await
            .expect("expired approval")
            .is_none()
    );
}

/// Exercises Hosted Compute pricing config, idempotent slice debits, the
/// Model/Hosted-Compute split of one credit balance, and usage listing.
pub async fn compute_billing_contract(store: &HostStore) {
    use neha::seam::{ComputeUsageDebit, DeploymentUsageDebit};

    let mut config = store.deployment_config().await.expect("the config");
    assert_eq!(config.hosted_compute_rate_micro_usd_per_hour, 0);
    assert!(!config.hosted_compute_rate_configured);
    assert!(!config.hosted_compute_paused);
    config.hosted_compute_rate_micro_usd_per_hour = 60_000;
    config.hosted_compute_rate_configured = true;
    config.hosted_compute_paused = true;
    config.updated_at = 1;
    store
        .set_deployment_config(&config)
        .await
        .expect("write the compute policy");
    let stored = store.deployment_config().await.expect("the stored config");
    assert_eq!(stored.hosted_compute_rate_micro_usd_per_hour, 60_000);
    assert!(stored.hosted_compute_rate_configured);
    assert!(stored.hosted_compute_paused);

    let account = Id::new();
    let other_account = Id::new();
    let space = Id::new();
    let other_space = Id::new();
    let computer = Id::new();
    let debit = |space: Id, slice: u64, cost: u64, created_at: i64| ComputeUsageDebit {
        idempotency_key: format!("compute:{space}:session:{slice}"),
        space_id: space,
        subject: None,
        computer_id: computer,
        session_id: "session".to_owned(),
        slice_index: slice,
        duration_seconds: 60,
        rate_micro_usd_per_hour: 60_000,
        cost_micro_usd: cost,
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
    };

    let first = store
        .record_host_compute_usage(&debit(space, 0, 1_000, 2_000), Some(account))
        .await
        .expect("the first slice");
    assert_eq!(first.spent_micro_usd, 1_000);
    assert_eq!(first.compute_spent_micro_usd, 1_000);
    let replay = store
        .record_host_compute_usage(&debit(space, 0, 1_000, 2_000), Some(account))
        .await
        .expect("the replayed slice");
    assert_eq!(
        replay, first,
        "a replayed idempotency key must neither debit again nor rewrite the row"
    );
    let second = store
        .record_host_compute_usage(&debit(space, 1, 500, 3_000), Some(account))
        .await
        .expect("the second slice");
    assert_eq!(second.spent_micro_usd, 1_500);
    assert_eq!(second.compute_spent_micro_usd, 1_500);

    let credit = store
        .account_credit(account)
        .await
        .expect("the credit read")
        .expect("the credit row");
    assert_eq!(credit.spent_micro_usd, 1_500);
    assert_eq!(credit.compute_spent_micro_usd, 1_500);

    // Model spend and Hosted Compute spend share one Account balance; only the
    // compute column moves for a compute slice.
    let model = store
        .record_deployment_usage(
            &DeploymentUsageDebit {
                idempotency_key: format!("{space}:run:call:0"),
                space_id: space,
                subject: None,
                provider_id: Id::new(),
                model_id: None,
                model_name: "model".to_owned(),
                usage: neha::usage::Usage::default(),
                cost_micro_usd: 300,
                cache_savings_micro_usd: 0,
                created_at: 3_500,
                month_key: "2026-12".to_owned(),
                day_key: "2026-12-10".to_owned(),
            },
            Some(account),
        )
        .await
        .expect("the Model debit");
    assert!(model);
    let credit = store
        .account_credit(account)
        .await
        .expect("the credit read")
        .expect("the credit row");
    assert_eq!(credit.spent_micro_usd, 1_800);
    assert_eq!(credit.compute_spent_micro_usd, 1_500);
    assert_eq!(
        credit.spent_micro_usd - credit.compute_spent_micro_usd,
        300,
        "the Model share is the balance minus Hosted Compute"
    );

    // Grant, pause, and revocation keep the Hosted Compute split intact.
    let granted = store
        .grant_account_credit(account, 5_000, Some("contract"), Id::new())
        .await
        .expect("the grant");
    assert_eq!(granted.compute_spent_micro_usd, 1_500);
    assert_eq!(granted.spent_micro_usd, 1_800);
    let suspended = store
        .set_account_credit_suspended(account, true)
        .await
        .expect("suspend");
    assert_eq!(suspended.compute_spent_micro_usd, 1_500);
    let revoked = store
        .revoke_account_credit(account, 1_000, None, Id::new())
        .await
        .expect("the revoke");
    assert_eq!(revoked.compute_spent_micro_usd, 1_500);

    store
        .record_host_compute_usage(&debit(other_space, 0, 250, 4_000), Some(other_account))
        .await
        .expect("another Space's slice");
    let all = store
        .list_host_compute_usage(None, None)
        .await
        .expect("all compute usage");
    assert_eq!(all.len(), 3);
    assert_eq!(
        all.iter().map(|row| row.created_at).collect::<Vec<_>>(),
        [4_000, 3_000, 2_000],
        "usage is listed newest first"
    );
    let one_space = store
        .list_host_compute_usage(None, Some(space))
        .await
        .expect("one Space's compute usage");
    assert_eq!(one_space.len(), 2);
    assert!(one_space.iter().all(|row| row.space_id == space));
    assert_eq!(
        one_space[1].idempotency_key,
        format!("compute:{space}:session:0")
    );
    assert_eq!(one_space[1].duration_seconds, 60);
    assert_eq!(one_space[1].rate_micro_usd_per_hour, 60_000);
    assert_eq!(one_space[1].cost_micro_usd, 1_000);
    let recent = store
        .list_host_compute_usage(Some(3_500), None)
        .await
        .expect("recent compute usage");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].space_id, other_space);

    // Billed seconds aggregate per Account in SQL, optionally for one Account.
    let mut seconds = store
        .list_host_compute_seconds_by_account(None)
        .await
        .expect("compute seconds per Account");
    seconds.sort_by_key(|(account_id, _)| *account_id);
    let mut expected = vec![(account, 120), (other_account, 60)];
    expected.sort_by_key(|(account_id, _)| *account_id);
    assert_eq!(seconds, expected);
    assert_eq!(
        store
            .list_host_compute_seconds_by_account(Some(account))
            .await
            .expect("one Account's compute seconds"),
        vec![(account, 120)]
    );

    // A Free (`$0/hr`) slice records usage without ever opening a balance row.
    let free_account = Id::new();
    let free_space = Id::new();
    let free = store
        .record_host_compute_usage(
            &ComputeUsageDebit {
                idempotency_key: format!("compute:{free_space}:free:0"),
                space_id: free_space,
                subject: None,
                computer_id: Id::new(),
                session_id: "free".to_owned(),
                slice_index: 0,
                duration_seconds: 60,
                rate_micro_usd_per_hour: 0,
                cost_micro_usd: 0,
                created_at: 5_000,
                month_key: "2026-12".to_owned(),
                day_key: "2026-12-10".to_owned(),
            },
            Some(free_account),
        )
        .await
        .expect("a Free slice");
    assert_eq!(free.spent_micro_usd, 0);
    assert_eq!(free.compute_spent_micro_usd, 0);
    assert!(
        store
            .account_credit(free_account)
            .await
            .expect("the credit read")
            .is_none(),
        "a $0 slice must not fabricate an exhausted balance"
    );
}

/// Exercises the Push Relay mailbox contract on both database backends:
/// per-Account channels, digest-only tokens, bounded FIFO eviction, ack,
/// inactivity `410`, collection, and session cascades.
pub async fn push_relay_contract(store: &HostStore) {
    let account = store
        .create_local_account(&unique_username("relay-owner"), "Relay", "hash", false, 1)
        .await
        .expect("the Account");
    let token = unique_token();
    let session = store
        .create_session(account.id, "browser", "Phone", &token)
        .await
        .expect("the Session");

    let now = neha::time::Timestamp::now().as_microseconds();
    let mut channels = Vec::new();
    for _ in 0..5 {
        let super::push_relay::CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        } = store
            .create_push_relay_channel(account.id, Some(session.id), None, now)
            .await
            .expect("create channel")
        else {
            panic!("expected channel creation below the per-Account quota");
        };
        channels.push((channel_id, stream_token));
    }
    assert_eq!(
        store
            .create_push_relay_channel(account.id, Some(session.id), None, now)
            .await
            .expect("sixth create"),
        super::push_relay::CreatePushRelayChannel::QuotaExceeded,
        "a sixth active channel is refused"
    );

    let (channel_id, stream_token) = channels[0].clone();
    let stored = store
        .push_relay_channel_token_hash_for_test(&channel_id)
        .await
        .expect("token hash")
        .expect("the channel");
    assert_eq!(stored, super::hash_token(&stream_token).to_vec());
    assert!(
        store
            .authenticate_push_relay_channel(&channel_id, "wrong", now)
            .await
            .expect("wrong token")
            .is_none()
    );
    assert_eq!(
        store
            .authenticate_push_relay_channel(&channel_id, &stream_token, now)
            .await
            .expect("authenticate")
            .expect("valid token")
            .account_id,
        account.id
    );

    // TTL 0 is rejected at the store boundary so no dead row can be inserted.
    assert!(
        store
            .enqueue_push_relay_message(&channel_id, b"zero-ttl", "aes128gcm", 0, now)
            .await
            .is_err(),
        "TTL 0 is refused"
    );

    // Fifty-one pushes retain exactly the newest fifty.
    for index in 0..51_u64 {
        let payload = index.to_be_bytes();
        let accepted = store
            .enqueue_push_relay_message(
                &channel_id,
                &payload,
                "aes128gcm",
                60,
                now + i64::try_from(index).unwrap(),
            )
            .await
            .expect("enqueue");
        assert!(matches!(
            accepted,
            super::push_relay::PushAccepted::Stored { .. }
        ));
    }
    let retained = store
        .push_relay_messages_for_channels(std::slice::from_ref(&channel_id), now + 100, 50)
        .await
        .expect("messages");
    assert_eq!(retained.len(), 50);
    assert_eq!(retained[0].payload, 1_u64.to_be_bytes());
    assert_eq!(retained[49].payload, 50_u64.to_be_bytes());

    // Ack deletes only the authenticated channel's ids. Check the foreign
    // channel while the message still exists so the guard is actually tested.
    let first_id = retained[0].id.clone();
    let (foreign_id, foreign_token) = channels[1].clone();
    assert_eq!(
        store
            .ack_push_relay_messages(&foreign_id, std::slice::from_ref(&first_id))
            .await
            .expect("foreign ack"),
        0
    );
    let still_there = store
        .push_relay_messages_for_channels(std::slice::from_ref(&channel_id), now + 100, 50)
        .await
        .expect("messages");
    assert_eq!(still_there.len(), 50);
    assert_eq!(
        store
            .ack_push_relay_messages(&channel_id, std::slice::from_ref(&first_id))
            .await
            .expect("ack"),
        1
    );
    assert!(
        store
            .authenticate_push_relay_channel(&foreign_id, &foreign_token, now)
            .await
            .expect("foreign channel")
            .is_some()
    );

    // Batch authentication resolves every credential in one read transaction,
    // preserving order and rejecting wrong tokens and unknown channels.
    let second_id = foreign_id.clone();
    let (third_id, third_token) = channels[2].clone();
    let fourth_id = channels[3].0.clone();
    store.reset_read_count_for_test();
    let authenticated = store
        .authenticate_push_relay_channels(
            &[
                (second_id.clone(), foreign_token.clone()),
                (third_id.clone(), "wrong-token".to_owned()),
                ("unknown-channel-id".to_owned(), third_token),
            ],
            now + 100,
        )
        .await
        .expect("batch authenticate");
    assert_eq!(
        store.read_count_for_test(),
        1,
        "one read transaction per batch"
    );
    assert_eq!(
        authenticated[0].as_ref().expect("second channel").id,
        second_id
    );
    assert!(authenticated[1].is_none());
    assert!(authenticated[2].is_none());

    // Batch reads return each channel's bounded slice in one read transaction,
    // ordered across channels by creation time.
    for (channel, payload, created_at) in [
        (second_id.as_str(), b"b0".as_slice(), now + 60),
        (third_id.as_str(), b"c0".as_slice(), now + 61),
    ] {
        store
            .enqueue_push_relay_message(channel, payload, "aes128gcm", 60, created_at)
            .await
            .expect("enqueue for batch read");
    }
    store.reset_read_count_for_test();
    let batch_messages = store
        .push_relay_messages_for_channels(
            &[third_id.clone(), second_id.clone(), channel_id.clone()],
            now + 100,
            2,
        )
        .await
        .expect("batch messages");
    assert_eq!(
        store.read_count_for_test(),
        1,
        "one read transaction per batch"
    );
    assert_eq!(
        batch_messages
            .iter()
            .map(|message| (message.channel_id.as_str(), message.payload.clone()))
            .collect::<Vec<_>>(),
        vec![
            (channel_id.as_str(), 2_u64.to_be_bytes().to_vec()),
            (channel_id.as_str(), 3_u64.to_be_bytes().to_vec()),
            (second_id.as_str(), b"b0".to_vec()),
            (third_id.as_str(), b"c0".to_vec()),
        ]
    );

    // Batch ack deletes matching (message id, channel id) pairs across channels
    // in one write transaction.
    let removed = store
        .ack_push_relay_batch(&[
            (second_id.clone(), vec![batch_messages[2].id.clone()]),
            (third_id.clone(), vec![batch_messages[3].id.clone()]),
        ])
        .await
        .expect("batch ack");
    assert_eq!(removed, 2);

    // Inactivity is reported before collection and collected by maintenance.
    let stale = now - super::push_relay::CHANNEL_INACTIVE_NANOS - 1;
    store
        .expire_push_relay_channel_for_test(&channel_id, stale)
        .await
        .expect("expire");
    assert!(matches!(
        store
            .push_relay_channel_status(&channel_id, now)
            .await
            .expect("status"),
        super::push_relay::PushRelayChannelStatus::Inactive
    ));
    assert!(matches!(
        store
            .enqueue_push_relay_message(&channel_id, b"late", "aes128gcm", 60, now)
            .await
            .expect("late push"),
        super::push_relay::PushAccepted::Gone
    ));
    let (removed_channels, removed_messages) = store.gc_push_relay(now).await.expect("gc");
    assert!(removed_channels >= 1);
    assert!(removed_messages >= 1);
    assert!(matches!(
        store
            .push_relay_channel_status(&channel_id, now)
            .await
            .expect("status"),
        super::push_relay::PushRelayChannelStatus::Missing
    ));

    // Batch touches refresh live channels only.
    store
        .expire_push_relay_channel_for_test(&fourth_id, stale)
        .await
        .expect("expire fourth channel");
    assert_eq!(
        store
            .touch_push_relay_channels(&[second_id.clone(), fourth_id.clone()], now + 200)
            .await
            .expect("batch touch"),
        1,
        "the idle channel is not revived"
    );

    // On PostgreSQL only one Host Pod sweeps a schema at a time: a sweep while
    // another transaction holds the GC lock commits without doing any work.
    #[cfg(feature = "postgres")]
    if let Some(control_pool) = store.control_pool() {
        let mut held = control_pool.begin().await.expect("GC lock transaction");
        let locked: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock($1, \
             hashtext(COALESCE(current_schema(), '')))",
        )
        .bind(neha_sql::advisory_locks::PUSH_RELAY_GC_LOCK)
        .fetch_one(&mut *held)
        .await
        .expect("hold the Push Relay GC lock");
        assert!(locked);
        assert_eq!(
            store.gc_push_relay(now + 200).await.expect("contended gc"),
            (0, 0),
            "a contended sweep is skipped"
        );
        held.rollback()
            .await
            .expect("release the Push Relay GC lock");
        let (removed_channels, _) = store
            .gc_push_relay(now + 200)
            .await
            .expect("uncontended gc");
        assert!(removed_channels >= 1, "the idle channel is collected");
    }

    // Revoking the Host Session cascades every remaining channel it created,
    // and attempting to create a channel with a revoked Session or disabled
    // Account is rejected atomically inside the write transaction.
    store.revoke_session(session.id).await.expect("revoke");
    for (channel_id, _) in &channels {
        assert!(
            store
                .push_relay_channel_status(channel_id, now)
                .await
                .expect("status after revoke")
                .is_missing()
        );
    }
    assert_eq!(
        store
            .create_push_relay_channel(account.id, Some(session.id), None, now)
            .await
            .expect("create with revoked session"),
        super::push_relay::CreatePushRelayChannel::Unauthorized,
        "a revoked Host Session cannot create a channel"
    );
    store
        .disable_account(account.id)
        .await
        .expect("disable account");
    assert_eq!(
        store
            .create_push_relay_channel(account.id, None, None, now)
            .await
            .expect("create for disabled account"),
        super::push_relay::CreatePushRelayChannel::Unauthorized,
        "a disabled Account cannot create a channel"
    );

    // A Space Session channel records its Space, and leaving the Space,
    // deleting it, or ending that Space Session cascades the channel.
    let owner = store
        .create_local_account(
            &unique_username("relay-space-owner"),
            "Owner",
            "hash",
            false,
            2,
        )
        .await
        .expect("the Space owner");
    let member = store
        .create_local_account(
            &unique_username("relay-space-member"),
            "Member",
            "hash",
            false,
            1,
        )
        .await
        .expect("the Space member");
    let member_session = store
        .create_session(member.id, "browser", "Phone", &unique_token())
        .await
        .expect("the member Host Session");
    let space_id = Id::new();
    store
        .insert_space(
            space_id,
            &unique_address("relay-space"),
            "Relay Space",
            owner.id,
        )
        .await
        .expect("the Space");
    store
        .activate_space(space_id)
        .await
        .expect("an active Space");
    assert!(
        store
            .add_space_member(space_id, member.id)
            .await
            .expect("the Membership")
    );
    let super::push_relay::CreatePushRelayChannel::Created {
        channel_id: leave_id,
        ..
    } = store
        .create_push_relay_channel(member.id, Some(member_session.id), Some(space_id), now)
        .await
        .expect("create leave channel")
    else {
        panic!("expected leave channel creation below the quota");
    };
    assert_eq!(
        store
            .touch_push_relay_channels(&[leave_id.clone(), "missing-channel-id".to_owned()], now)
            .await
            .expect("touch count"),
        1,
        "touch returns the exact number of live channels updated"
    );
    store
        .remove_space_member(space_id, member.id)
        .await
        .expect("remove the Member");
    assert!(
        store
            .push_relay_channel_status(&leave_id, now)
            .await
            .expect("status after removal")
            .is_missing(),
        "leaving a Space deletes the channels registered from it"
    );
    assert_eq!(
        store
            .create_push_relay_channel(member.id, Some(member_session.id), Some(space_id), now)
            .await
            .expect("create after leaving space"),
        super::push_relay::CreatePushRelayChannel::Unauthorized,
        "a departed Space Member cannot create a Space-bound channel"
    );

    let super::push_relay::CreatePushRelayChannel::Created {
        channel_id: delete_id,
        ..
    } = store
        .create_push_relay_channel(owner.id, None, Some(space_id), now)
        .await
        .expect("create delete channel")
    else {
        panic!("expected delete channel creation below the quota");
    };
    store
        .delete_space(space_id, owner.id, "Relay Space", now)
        .await
        .expect("delete the Space");
    assert!(
        store
            .push_relay_channel_status(&delete_id, now)
            .await
            .expect("status after Space delete")
            .is_missing(),
        "deleting a Space deletes its relay channels"
    );
}

trait ChannelStatusExt {
    fn is_missing(&self) -> bool;
}

impl ChannelStatusExt for super::push_relay::PushRelayChannelStatus {
    fn is_missing(&self) -> bool {
        matches!(self, super::push_relay::PushRelayChannelStatus::Missing)
    }
}

/// Exercises expired-session cleanup on every Host backend: an expired root
/// Session, its derived and orphaned Space credentials, and an expired handoff
/// leave, while live credentials and a consumed handoff an in-flight issuance
/// still rechecks stay.
pub async fn expired_session_cleanup_contract(store: &HostStore) {
    use neha::time::Timestamp;

    let owner = store
        .create_local_account(&unique_username("cleanup"), "Owner", "hash", false, 2)
        .await
        .unwrap();
    let space_id = Id::new();
    store
        .insert_space(space_id, &unique_address("cleanup"), "Cleanup", owner.id)
        .await
        .unwrap();
    store.activate_space(space_id).await.unwrap();
    let now = Timestamp::now().as_microseconds();
    let live_token = unique_token();
    let live = store
        .create_session(owner.id, "browser", "Live", &live_token)
        .await
        .unwrap();
    let live_space_token = store
        .issue_space_session(space_id, owner.id, live.id)
        .await
        .unwrap();
    let stale = store
        .create_session(owner.id, "browser", "Idle", &unique_token())
        .await
        .unwrap();
    let aged = store
        .create_session(owner.id, "browser", "Aged", &unique_token())
        .await
        .unwrap();
    let stale_space_token = store
        .issue_space_session(space_id, owner.id, stale.id)
        .await
        .unwrap();

    let orphan_token = super::random_token();
    let expired_hash = unique_token();
    let consumed_hash = unique_token();
    {
        let mut tx = store.begin_write().await.unwrap();
        {
            let mut exec = tx.exec();
            let (idle_cutoff, age_cutoff) = super::sessions::liveness_cutoffs(now);
            for (column, cutoff, session) in [
                ("last_seen", idle_cutoff, stale.id),
                ("created_at", age_cutoff, aged.id),
            ] {
                let mut expired = exec.sql();
                expired
                    .push("UPDATE host_sessions SET ")
                    .push(column)
                    .push(" = ")
                    .bind(cutoff)
                    .push(" WHERE id = ")
                    .bind(session);
                exec.execute(expired).await.unwrap();
            }
            let orphan_hash = super::hash_token(&orphan_token);
            let mut orphan = exec.sql();
            orphan
                .insert_unscoped("space_sessions")
                .col("id", Id::new())
                .col("token_hash", &orphan_hash)
                .col("space_id", space_id)
                .col("account_id", owner.id)
                .col("host_session_id", Id::new())
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(orphan).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    store
        .create_handoff(&expired_hash, space_id, owner.id, live.id, now - 1)
        .await
        .unwrap();
    store
        .create_handoff(
            &consumed_hash,
            space_id,
            owner.id,
            live.id,
            now + 60_000_000,
        )
        .await
        .unwrap();
    assert!(
        store
            .consume_handoff(&consumed_hash, space_id)
            .await
            .unwrap()
            .is_some()
    );

    store.prune_expired_sessions(now).await.unwrap();
    assert_eq!(store.session_ids(owner.id).await.unwrap(), [live.id]);
    let mut read = store.begin_read().await.unwrap();
    let mut exec = read.exec();
    let mut q = exec.sql();
    q.push("SELECT 1 FROM handoffs WHERE code_hash = ")
        .bind(&expired_hash);
    assert!(exec.fetch_optional(q).await.unwrap().is_none());
    drop(read);
    assert!(
        store
            .resolve_space_session(space_id, &live_space_token)
            .await
            .unwrap()
            .is_some()
    );
    for token in [&stale_space_token, &orphan_token] {
        assert!(
            store
                .resolve_space_session(space_id, token.as_str())
                .await
                .unwrap()
                .is_none()
        );
    }
    // Issuance rechecks the consumed row, so cleanup keeps it until expiry.
    store
        .issue_space_session_from_handoff(space_id, owner.id, live.id, &consumed_hash)
        .await
        .unwrap();
}
