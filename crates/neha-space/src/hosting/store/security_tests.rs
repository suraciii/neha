//! Backend-neutral Control Plane security storage contract.

use neha::id::Id;

use super::{DeviceLoginState, HostError, HostStore};

/// Exercises passkey storage, live Session counts, and revocation atomically.
pub(crate) async fn passkey_contract(store: &HostStore) {
    let account = store
        .create_local_account("alice", "Alice", "hash", false, 2)
        .await
        .expect("the Account");
    let other = store
        .create_local_account("bob", "Bob", "hash", false, 1)
        .await
        .expect("another Account");
    let other_session = store
        .create_session(other.id, "browser", "Other", &[12; 32])
        .await
        .expect("the other Session");
    let session = store
        .create_session(account.id, "browser", "Web", &[1; 32])
        .await
        .expect("the authorizing Session");
    let stored = store
        .add_passkey(account.id, session.id, b"credential", "{}", Some(" Phone "))
        .await
        .expect("the passkey");
    assert_eq!(stored.name.as_deref(), Some(" Phone "));
    assert_eq!(store.passkeys(account.id).await.expect("passkeys").len(), 1);
    assert!(
        !store
            .rename_passkey(other.id, other_session.id, b"credential", Some("Other"))
            .await
            .expect("another Account cannot rename it")
    );
    assert!(
        store
            .rename_passkey(account.id, session.id, b"credential", Some("Work phone"))
            .await
            .expect("rename")
    );
    let signed_in = store
        .finish_passkey_sign_in(
            account.id,
            b"credential",
            "browser",
            "Web",
            &[2; 32],
            Box::new(|_| Ok(None)),
        )
        .await
        .expect("the passkey Session");
    assert_eq!(signed_in.passkey_id, Some(b"credential".to_vec()));
    let space_id = Id::new();
    store
        .reserve_space(space_id, "security", "Security", account.id, 2, None)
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
        .remove_passkey(account.id, b"credential")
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
            .authenticate(&[2; 32])
            .await
            .expect("authentication")
            .is_none()
    );
}

/// Exercises sealed Authenticator storage and monotonic step consumption.
pub(crate) async fn authenticator_contract(store: &HostStore) {
    let account = store
        .create_local_account("totpuser", "TOTP User", "hash", false, 1)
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
    let session = store
        .finish_authenticator_sign_in(
            account.id,
            "hash",
            &sealed,
            11,
            "cli",
            "Workstation",
            &[3; 32],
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
                "cli",
                "Workstation",
                &[4; 32],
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
}

/// Exercises the complete CLI device-code lifecycle and expiry.
pub(crate) async fn device_login_contract(store: &HostStore) {
    let account = store
        .create_local_account("deviceuser", "Device User", "hash", false, 1)
        .await
        .expect("the Account");
    let now = neha::time::Timestamp::now().as_microseconds();
    let started = store
        .begin_device_login(
            now,
            "Workstation",
            &[5; 32],
            &super::hash_token("poll-secret"),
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
            .poll_device_login(&started.device, "poll-secret", now)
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
            .poll_device_login(&started.device, "poll-secret", now)
            .await
            .expect("approved poll"),
        Some(DeviceLoginState::Approved {
            account: account.clone(),
        })
    );
    let (authenticated, session) = store
        .authenticate(&[5; 32])
        .await
        .expect("the CLI token authenticates")
        .expect("the live CLI Session");
    assert_eq!(authenticated.id, account.id);
    assert_eq!(session.kind, "cli");
    assert_eq!(session.name, "Workstation");

    let denied = store
        .begin_device_login(now, "Denied", &[7; 32], &super::hash_token("poll-secret"))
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
            .poll_device_login(&denied.device, "poll-secret", now)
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
        .begin_device_login(now, "Expired", &[9; 32], &super::hash_token("poll-secret"))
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
            .poll_device_login(&expired.device, "poll-secret", later)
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
