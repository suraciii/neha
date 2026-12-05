//! The Space identity's integration tests: real Homes and a real SQLite record.
//!
//! These were the `#[cfg(test)] mod tests` of `src/identity.rs`. Every one
//! opens a Home, so none stayed a unit test; the internals they need come from
//! `neha_space::test_support::identity`.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::role::Role;
use neha_space::home::Home;
use neha_space::identity::{
    Account, DeviceLoginStart, DeviceLoginState, INVITATION_TTL_SECS, Identity, IdentityError,
    MAX_CODE_TRIES, MAX_LOCAL_TICKETS_PER_OWNER, MAX_PASSKEY_NAME_CHARS, MAX_PENDING_PAIRINGS,
    MAX_PENDING_PER_SOURCE, PAIRING_TTL_SECS, PairingClaim, PairingRequest, PairingState,
    SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS, SessionClient, normalize_passkey_name,
};
use neha_space::test_support::identity::{
    CODE_ALPHABET, VERSION_ONE_STATEMENTS, VERSION_TWO_STATEMENTS, digest, pool,
};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection};

async fn identity() -> (tempfile::TempDir, Home, Identity) {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let identity = Identity::open(&home).await.unwrap();

    (dir, home, identity)
}

/// Starts a device login with the digests the CLI would send.
async fn start_device_login(
    identity: &Identity,
    source: &str,
    client: &str,
    token: &str,
    poll: &str,
) -> DeviceLoginStart {
    let token_hash = neha_space::test_support::identity::digest(token);
    let poll_hash = neha_space::test_support::identity::digest(poll);
    identity
        .begin_device_login(source, client, &token_hash, &poll_hash)
        .await
        .unwrap()
}

/// Claims and finishes a pairing the way the command does, for tests that
/// only need a bonded Computer.
///
/// The command's real order is reserve, finalize, append; these tests have
/// no record to append, so the two identity steps run together.
trait ClaimPairing {
    async fn claim_pairing(
        &self,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError>;
    async fn claim_pairing_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError>;
}

impl ClaimPairing for Identity {
    async fn claim_pairing(
        &self,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        if !self.reserve_pairing(code, owner, computer).await? {
            return Ok(false);
        }
        self.finalize_pairing(owner, computer).await
    }

    async fn claim_pairing_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        if !self
            .test_reserve_pairing_at(now, code, owner, computer)
            .await?
        {
            return Ok(false);
        }
        self.finalize_pairing(owner, computer).await
    }
}

#[tokio::test]
async fn creates_the_admin_and_authenticates_its_token() {
    let (_dir, _home, identity) = identity().await;
    let (account, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    let authenticated = identity.authenticate(&token).await.unwrap();

    assert!(account.is_admin);
    assert_eq!(authenticated, Some(account));
}

#[tokio::test]
async fn logs_in_with_the_password() {
    let (_dir, _home, identity) = identity().await;
    identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    let (account, token) = identity
        .login("Ada", "correct horse battery")
        .await
        .unwrap();

    assert_eq!(account.display_name, "Ada");
    assert!(identity.authenticate(&token).await.unwrap().is_some());
}

#[tokio::test]
async fn a_name_signs_in_in_any_case_and_is_taken_in_any_case() {
    let (_dir, _home, identity) = identity().await;
    identity
        .create_owner("Grace", "correct horse battery")
        .await
        .unwrap();

    // The name was chosen once; how it is typed at sign-in does not matter.
    for typed in ["grace", "GRACE", "Grace"] {
        let (account, _token) = identity
            .login(typed, "correct horse battery")
            .await
            .unwrap();
        assert_eq!(account.display_name, "Grace", "typed {typed}");
    }
    // Another account cannot take the name in any case.
    for taken in ["grace", "GRACE"] {
        assert!(matches!(
            identity
                .create_invited(Id::new(), taken, "correct horse battery")
                .await,
            Err(neha_space::identity::IdentityError::NameTaken)
        ));
    }
    assert!(
        identity
            .create_invited(Id::new(), "Graça", "correct horse battery")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn rejects_a_wrong_password() {
    let (_dir, _home, identity) = identity().await;
    identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    let error = identity.login("Ada", "wrong password").await;

    assert!(matches!(error, Err(IdentityError::InvalidCredentials)));
}

#[tokio::test]
async fn rejects_a_second_admin_and_a_taken_name() {
    let (_dir, _home, identity) = identity().await;
    identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    let second = identity
        .create_owner("Grace", "correct horse battery")
        .await;

    assert!(matches!(second, Err(IdentityError::AlreadyInitialized)));
    assert!(identity.has_accounts().await.unwrap());
}

#[tokio::test]
async fn stores_only_the_token_digest() {
    let (_dir, _home, identity) = identity().await;
    let (_account, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    let rows: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token_hash FROM sessions")
        .fetch_all(pool(&identity))
        .await
        .unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].len(), 32);
    assert_ne!(rows[0], token.as_bytes());
    assert!(
        identity
            .authenticate("not a token")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn validates_the_name_and_password() {
    let (_dir, _home, identity) = identity().await;

    assert!(matches!(
        identity.create_owner("   ", "correct horse battery").await,
        Err(IdentityError::InvalidName)
    ));
    assert!(matches!(
        identity.create_owner("Ada", "short").await,
        Err(IdentityError::WeakPassword)
    ));
}

#[tokio::test]
async fn shows_a_pairing_code_once_and_uses_it_once() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/home/ada/neha", "machine-token", "poll-secret")
        .await
        .unwrap();

    let request = identity.pairing_request(&start.code).await.unwrap();

    assert_eq!(
        request,
        Some(PairingRequest {
            device: start.device.clone(),
            machine: "laptop".to_owned(),
            workspace: "/home/ada/neha".to_owned(),
        })
    );
    assert_eq!(
        identity.pairing_request("ZZZZZZZZ").await.unwrap(),
        None,
        "an unknown code names no pairing"
    );
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .claim_pairing(&start.code, owner, computer)
            .await
            .unwrap()
    );
    assert!(
        identity
            .pairing_request(&start.code)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !identity
            .claim_pairing(&start.code, owner, Id::new())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_reserved_pairing_is_pending_until_it_is_finalized() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();

    assert!(
        identity
            .reserve_pairing(&start.code, owner, computer)
            .await
            .unwrap()
    );

    // The code is consumed and the token row is reserved, but not final:
    // the machine may not act yet.
    assert_eq!(
        identity.pairing(&start.device, "poll").await.unwrap(),
        Some(PairingState::Pending)
    );
    assert_eq!(identity.authenticate_computer("token").await.unwrap(), None);
    let finalized: i64 =
        sqlx::query_scalar("SELECT finalized FROM computer_tokens WHERE computer_id = ?")
            .bind(computer.to_string())
            .fetch_one(pool(&identity))
            .await
            .unwrap();
    assert_eq!(finalized, 0, "the reserve writes the token unfinalized");
    assert_eq!(
        identity.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner,
            computer,
            finalized: false,
        }]
    );

    assert!(identity.finalize_pairing(owner, computer).await.unwrap());
    let finalized: i64 =
        sqlx::query_scalar("SELECT finalized FROM computer_tokens WHERE computer_id = ?")
            .bind(computer.to_string())
            .fetch_one(pool(&identity))
            .await
            .unwrap();
    assert_eq!(finalized, 1);
    assert_eq!(
        identity.pairing(&start.device, "poll").await.unwrap(),
        Some(PairingState::Approved { computer })
    );
    assert_eq!(
        identity.authenticate_computer("token").await.unwrap(),
        Some(computer),
        "only the final step admits the machine"
    );
    assert!(
        identity
            .pairing_claims()
            .await
            .unwrap()
            .first()
            .is_some_and(|claim| claim.finalized)
    );
}

#[tokio::test]
async fn releasing_a_reserved_pairing_makes_the_code_usable_again() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .reserve_pairing(&start.code, owner, computer)
            .await
            .unwrap()
    );

    assert!(identity.release_pairing(owner, computer).await.unwrap());

    assert_eq!(
        identity.pairing(&start.device, "poll").await.unwrap(),
        Some(PairingState::Pending),
        "a released claim leaves the machine waiting, not approved"
    );
    assert_eq!(identity.authenticate_computer("token").await.unwrap(), None);
    assert!(identity.pairing_claims().await.unwrap().is_empty());
    assert!(
        identity
            .pairing_request(&start.code)
            .await
            .unwrap()
            .is_some(),
        "the User may enter the code again"
    );
    assert!(
        identity
            .reserve_pairing(&start.code, Id::new(), Id::new())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_typed_code_ignores_case_and_surrounding_space() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let typed = format!(" {} ", start.code.to_lowercase());
    let request = identity.pairing_request(&typed).await.unwrap();
    assert!(request.is_some());

    // The code is shown as XXXX-XXXX, so the dash is part of what a User may
    // type; the hash names the eight letters alone.
    let dashed = format!(
        " {}-{} ",
        start.code[..4].to_lowercase(),
        start.code[4..].to_lowercase()
    );
    assert!(
        identity.pairing_request(&dashed).await.unwrap().is_some(),
        "a code typed with its displayed dash must work"
    );
}

#[tokio::test]
async fn a_pairing_code_expires() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    let start = identity
        .test_begin_pairing_at(now, "laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let expires_at = now + PAIRING_TTL_SECS * 1_000_000;

    assert!(
        identity
            .test_pairing_request_at(expires_at - 1, &start.code)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        identity
            .test_pairing_request_at(expires_at, &start.code)
            .await
            .unwrap(),
        None
    );
    assert!(
        !identity
            .claim_pairing_at(expires_at, &start.code, Id::new(), Id::new())
            .await
            .unwrap()
    );
    assert_eq!(
        identity
            .test_pairing_at(expires_at, &start.device, "poll")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn an_approved_pairing_expires_with_its_code() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    let start = identity
        .test_begin_pairing_at(now, "laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let computer = Id::new();
    assert!(
        identity
            .claim_pairing_at(now, &start.code, Id::new(), computer)
            .await
            .unwrap()
    );
    let expires_at = now + PAIRING_TTL_SECS * 1_000_000;
    assert_eq!(
        identity
            .test_pairing_at(expires_at - 1, &start.device, "poll")
            .await
            .unwrap(),
        Some(PairingState::Approved { computer })
    );
    assert_eq!(
        identity
            .test_pairing_at(expires_at, &start.device, "poll")
            .await
            .unwrap(),
        None,
        "an expired pairing is not approved or pending, it is gone"
    );
    assert_eq!(
        identity.authenticate_computer("token").await.unwrap(),
        Some(computer),
        "the Computer and its token outlive the pairing row"
    );
}

#[tokio::test]
async fn a_full_quota_refuses_another_pairing() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    // One source may not fill the queue, so fill it one source at a time.
    let mut starts = Vec::new();
    for index in 0..MAX_PENDING_PAIRINGS {
        starts.push(
            identity
                .test_begin_pairing_from_at(
                    now + index,
                    &format!("source-{index}"),
                    "laptop",
                    "/ws",
                    "token",
                    "poll",
                )
                .await
                .unwrap(),
        );
    }

    let error = identity
        .test_begin_pairing_from_at(
            now + MAX_PENDING_PAIRINGS,
            "one-more-source",
            "laptop",
            "/ws",
            "token",
            "poll",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, IdentityError::TooManyPending),
        "a full queue refuses instead of evicting a waiting User"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(rows, MAX_PENDING_PAIRINGS, "the store stays bounded");
    assert_eq!(
        identity
            .test_pairing_at(now, &starts[0].device, "poll")
            .await
            .unwrap(),
        Some(PairingState::Pending),
        "a refused start leaves the waiting pairings alone"
    );
}

#[tokio::test]
async fn one_source_cannot_fill_the_waiting_queue() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    for index in 0..MAX_PENDING_PER_SOURCE {
        identity
            .test_begin_pairing_from_at(
                now + index,
                "one-machine",
                "laptop",
                "/ws",
                "token",
                "poll",
            )
            .await
            .unwrap();
    }

    let error = identity
        .test_begin_pairing_from_at(
            now + MAX_PENDING_PER_SOURCE,
            "one-machine",
            "laptop",
            "/ws",
            "token",
            "poll",
        )
        .await
        .unwrap_err();
    assert!(matches!(error, IdentityError::TooManyPending));
    // Another source still has room: the cap is per source, not global yet.
    identity
        .test_begin_pairing_from_at(now, "another-machine", "laptop", "/ws", "token", "poll")
        .await
        .expect("a different source is not affected by the first source's cap");
}

#[tokio::test]
async fn a_claimed_pairing_does_not_take_a_waiting_slot() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    let mut starts = Vec::new();
    for index in 0..MAX_PENDING_PAIRINGS {
        starts.push(
            identity
                .test_begin_pairing_from_at(
                    now + index,
                    &format!("source-{index}"),
                    "laptop",
                    "/ws",
                    "token",
                    "poll",
                )
                .await
                .unwrap(),
        );
    }
    // One pairing is claimed and finished: it leaves the waiting count and
    // must survive a full queue.
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .claim_pairing_at(now, &starts[0].code, owner, computer)
            .await
            .unwrap()
    );
    // The queue has room for one more waiting pairing now.
    identity
        .test_begin_pairing_from_at(
            now + MAX_PENDING_PAIRINGS,
            "one-more-source",
            "laptop",
            "/ws",
            "token",
            "poll",
        )
        .await
        .expect("a claimed pairing frees a waiting slot");

    assert_eq!(
        identity.authenticate_computer("token").await.unwrap(),
        Some(computer),
        "a finished claim keeps its token"
    );
    assert_eq!(
        identity.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner,
            computer,
            finalized: true,
        }]
    );
}

#[tokio::test]
async fn starting_a_pairing_clears_expired_unclaimed_rows() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    for index in 0..MAX_PENDING_PAIRINGS {
        identity
            .test_begin_pairing_from_at(
                now,
                &format!("source-{index}"),
                "laptop",
                "/ws",
                "token",
                "poll",
            )
            .await
            .unwrap();
    }
    let later = now + PAIRING_TTL_SECS * 1_000_000;

    let start = identity
        .test_begin_pairing_from_at(later, "new-source", "laptop", "/ws", "token", "poll")
        .await
        .expect("expired pairings stop holding the quota");

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(rows, 1, "expired rows are deleted, the new one is kept");
    assert_eq!(
        identity
            .test_pairing_at(later, &start.device, "poll")
            .await
            .unwrap(),
        Some(PairingState::Pending)
    );
}

#[tokio::test]
async fn expired_cleanup_never_deletes_a_claimed_pairing() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    let start = identity
        .test_begin_pairing_at(now, "laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .test_reserve_pairing_at(now, &start.code, owner, computer)
            .await
            .unwrap()
    );
    let later = now + PAIRING_TTL_SECS * 1_000_000;
    identity
        .test_begin_pairing_at(later, "laptop", "/ws", "token", "poll")
        .await
        .unwrap();

    // The claim's code row expired, but only the start-up reconciliation
    // may move a claim, so it is still there to be finished.
    assert_eq!(
        identity.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner,
            computer,
            finalized: false,
        }]
    );
    assert!(
        identity.finalize_pairing(owner, computer).await.unwrap(),
        "a claimed row outlives its code's expiry"
    );
    assert_eq!(
        identity.authenticate_computer("token").await.unwrap(),
        Some(computer)
    );
}

#[tokio::test]
async fn a_token_held_by_another_computer_cannot_be_reserved() {
    let (_dir, _home, identity) = identity().await;
    let first = identity
        .begin_pairing("laptop", "/ws", "shared-token", "poll")
        .await
        .unwrap();
    let first_computer = Id::new();
    assert!(
        identity
            .claim_pairing(&first.code, Id::new(), first_computer)
            .await
            .unwrap()
    );

    let second = identity
        .begin_pairing("desktop", "/ws", "shared-token", "poll")
        .await
        .unwrap();
    let owner = Id::new();
    let second_computer = Id::new();
    assert!(
        matches!(
            identity
                .reserve_pairing(&second.code, owner, second_computer)
                .await,
            Err(IdentityError::TokenTaken)
        ),
        "the token's primary key reserves it for one Computer only"
    );
    // A failed reserve rolls the claim back: the second code stays usable
    // and no half-claim is left behind.
    assert_eq!(
        identity.pairing(&second.device, "poll").await.unwrap(),
        Some(PairingState::Pending)
    );
    let secondary: Option<String> =
        sqlx::query_scalar("SELECT owner FROM computer_codes WHERE device_id = ?")
            .bind(&second.device)
            .fetch_one(pool(&identity))
            .await
            .unwrap();
    assert_eq!(secondary, None, "the losing reserve leaves no claim");
    assert_eq!(
        identity
            .authenticate_computer("shared-token")
            .await
            .unwrap(),
        Some(first_computer),
        "the first Computer keeps its token"
    );
}

#[tokio::test]
async fn a_reserved_token_cannot_be_reserved_by_another_claim() {
    let (_dir, _home, identity) = identity().await;
    let first = identity
        .begin_pairing("laptop", "/ws", "token", "poll-one")
        .await
        .unwrap();
    let second = identity
        .begin_pairing("desktop", "/ws", "token", "poll-two")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .reserve_pairing(&first.code, owner, computer)
            .await
            .unwrap()
    );

    let other_owner = Id::new();
    let other_computer = Id::new();
    assert!(
        matches!(
            identity
                .reserve_pairing(&second.code, other_owner, other_computer)
                .await,
            Err(IdentityError::TokenTaken)
        ),
        "an unfinalized reservation already owns the token"
    );
    assert_eq!(
        identity.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner,
            computer,
            finalized: false,
        }]
    );
}

#[tokio::test]
async fn finishing_a_cleaned_up_claim_reports_that_it_is_gone() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    let start = identity
        .test_begin_pairing_at(now, "laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .test_reserve_pairing_at(now, &start.code, owner, computer)
            .await
            .unwrap()
    );
    sqlx::query("DELETE FROM computer_codes WHERE owner = ?")
        .bind(owner.to_string())
        .execute(pool(&identity))
        .await
        .unwrap();

    assert!(
        !identity.finalize_pairing(owner, computer).await.unwrap(),
        "a claim whose row is gone cannot report success"
    );
    assert_eq!(identity.authenticate_computer("token").await.unwrap(), None);
}

#[tokio::test]
async fn finishing_a_claim_twice_is_idempotent() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .reserve_pairing(&start.code, owner, computer)
            .await
            .unwrap()
    );
    assert!(identity.finalize_pairing(owner, computer).await.unwrap());
    assert!(identity.finalize_pairing(owner, computer).await.unwrap());
    assert_eq!(
        identity.authenticate_computer("token").await.unwrap(),
        Some(computer)
    );
}

#[tokio::test]
async fn two_machines_starting_at_once_keep_the_store_bounded() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    for index in 0..MAX_PENDING_PAIRINGS - 1 {
        identity
            .test_begin_pairing_from_at(
                now,
                &format!("source-{index}"),
                "laptop",
                "/ws",
                "token",
                "poll",
            )
            .await
            .unwrap();
    }

    let (first, second) = tokio::join!(
        identity.test_begin_pairing_from_at(now, "one", "one", "/ws", "token", "poll"),
        identity.test_begin_pairing_from_at(now, "two", "two", "/ws", "token", "poll"),
    );
    let accepted = usize::from(first.is_ok()) + usize::from(second.is_ok());
    assert_eq!(
        accepted, 1,
        "one start fills the last slot and the other is refused: {first:?} {second:?}"
    );
    let refused = if first.is_err() { first } else { second };
    assert!(
        matches!(refused, Err(IdentityError::TooManyPending)),
        "the queue refuses instead of growing: {refused:?}"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(rows, MAX_PENDING_PAIRINGS);
}

#[tokio::test]
async fn a_pairing_code_stops_working_after_its_tries() {
    let (_dir, _home, identity) = identity().await;
    let now = 1_000_000_i64;
    let start = identity
        .test_begin_pairing_at(now, "laptop", "/ws", "token", "poll")
        .await
        .unwrap();

    for _ in 0..MAX_CODE_TRIES {
        assert!(
            identity
                .test_pairing_request_at(now, &start.code)
                .await
                .unwrap()
                .is_some()
        );
    }

    assert!(
        identity
            .test_pairing_request_at(now, &start.code)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !identity
            .claim_pairing_at(now, &start.code, Id::new(), Id::new())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn pairing_stays_pending_until_the_user_approves_it() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();

    assert_eq!(
        identity.pairing(&start.device, "poll").await.unwrap(),
        Some(PairingState::Pending)
    );
    assert_eq!(
        identity.pairing(&start.device, "wrong").await.unwrap(),
        None
    );
    assert_eq!(
        identity.pairing("unknown-device", "poll").await.unwrap(),
        None
    );

    let computer = Id::new();
    assert!(
        identity
            .claim_pairing(&start.code, Id::new(), computer)
            .await
            .unwrap()
    );
    assert_eq!(
        identity.pairing(&start.device, "poll").await.unwrap(),
        Some(PairingState::Approved { computer })
    );
}

#[tokio::test]
async fn only_one_of_two_concurrent_claims_wins() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();
    let ada = Id::new();
    let grace = Id::new();
    let first = Id::new();
    let second = Id::new();

    let (one, two) = tokio::join!(
        identity.claim_pairing(&start.code, ada, first),
        identity.claim_pairing(&start.code, grace, second),
    );
    let one = one.unwrap();
    let two = two.unwrap();

    assert_ne!(one, two, "one claim must lose");
    let (winner_owner, winner) = if one { (ada, first) } else { (grace, second) };
    assert_eq!(
        identity.pairing(&start.device, "poll").await.unwrap(),
        Some(PairingState::Approved { computer: winner })
    );
    assert_eq!(
        identity.pairing_claims().await.unwrap(),
        vec![PairingClaim {
            owner: winner_owner,
            computer: winner,
            finalized: true,
        }],
        "the code admits one User, not both"
    );
    assert_eq!(
        identity.authenticate_computer("token").await.unwrap(),
        Some(winner)
    );
}

#[tokio::test]
async fn the_pairing_tables_store_only_hashes() {
    let (_dir, _home, identity) = identity().await;
    let token = "machine-token-plaintext";
    let poll_secret = "poll-secret-plaintext";
    let start = identity
        .begin_pairing("laptop", "/ws", token, poll_secret)
        .await
        .unwrap();
    assert!(
        identity
            .claim_pairing(&start.code, Id::new(), Id::new())
            .await
            .unwrap()
    );

    let code_hash: Vec<u8> = sqlx::query_scalar("SELECT code_hash FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    let poll_hash: Vec<u8> = sqlx::query_scalar("SELECT poll_hash FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    let token_hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();

    assert_eq!(code_hash, digest(&start.code));
    assert_eq!(poll_hash, digest(poll_secret));
    assert_eq!(token_hash, digest(token));
    for hash in [&code_hash, &poll_hash, &token_hash] {
        assert_eq!(hash.len(), 32);
    }
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM computer_tokens")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(stored, digest(token));
    assert_ne!(stored, token.as_bytes());
}

#[tokio::test]
async fn a_computer_authenticates_with_the_token_the_machine_keeps() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "machine-token", "poll")
        .await
        .unwrap();
    let computer = Id::new();
    assert!(
        identity
            .claim_pairing(&start.code, Id::new(), computer)
            .await
            .unwrap()
    );

    assert_eq!(
        identity
            .authenticate_computer("machine-token")
            .await
            .unwrap(),
        Some(computer)
    );
    assert_eq!(
        identity.authenticate_computer("not-a-token").await.unwrap(),
        None
    );
    let (_account, account_token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    assert_eq!(
        identity
            .authenticate_computer(&account_token)
            .await
            .unwrap(),
        None,
        "an account token is not a Computer token"
    );
}

#[tokio::test]
async fn pairing_codes_and_devices_have_the_expected_shape() {
    let (_dir, _home, identity) = identity().await;
    let start = identity
        .begin_pairing("laptop", "/ws", "token", "poll")
        .await
        .unwrap();

    assert_eq!(CODE_ALPHABET.len(), 32);
    assert_eq!(start.code.len(), 8);
    assert!(start.code.bytes().all(|byte| CODE_ALPHABET.contains(&byte)));
    assert_eq!(URL_SAFE_NO_PAD.decode(&start.device).unwrap().len(), 16);
}

async fn version_one_database(path: &std::path::Path, token: &str) -> Account {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .busy_timeout(Duration::from_secs(5));
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    for statement in VERSION_ONE_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 1")
        .execute(&mut connection)
        .await
        .unwrap();
    let account = Account {
        id: Id::new(),
        display_name: "Legacy Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
             VALUES (?, ?, 'unused', 1, 0)",
    )
    .bind(account.id.to_string())
    .bind(&account.display_name)
    .execute(&mut connection)
    .await
    .unwrap();
    let token_hash = digest(token);
    // A legacy token carries when it was made, and the session lifetime then
    // applies to it like any other.
    let created_at = neha::time::Timestamp::now().as_microseconds();
    sqlx::query("INSERT INTO tokens (token_hash, account_id, created_at) VALUES (?, ?, ?)")
        .bind(token_hash.as_slice())
        .bind(account.id.to_string())
        .bind(created_at)
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    account
}

#[tokio::test]
async fn opening_a_version_one_database_keeps_accounts_and_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let account = version_one_database(&home.db_path(), "legacy-token").await;

    let identity = Identity::open(&home).await.unwrap();

    assert!(identity.has_accounts().await.unwrap());
    assert_eq!(
        identity.authenticate("legacy-token").await.unwrap(),
        Some(account)
    );
}

#[tokio::test]
async fn opening_a_home_renames_and_upgrades_the_legacy_database() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("db").join("neha-1.sqlite3");
    let account = version_one_database(&legacy, "legacy-token").await;

    let home = Home::open(dir.path()).unwrap();
    let identity = Identity::open(&home).await.unwrap();

    assert!(!legacy.exists(), "the legacy file must be renamed");
    assert!(home.db_path().exists());
    assert_eq!(
        identity.authenticate("legacy-token").await.unwrap(),
        Some(account)
    );
}

async fn version_two_database(path: &std::path::Path, token: &str, computer: Id) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .busy_timeout(Duration::from_secs(5));
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    for statement in VERSION_ONE_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    for statement in VERSION_TWO_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut connection)
            .await
            .unwrap();
    }
    sqlx::query("PRAGMA user_version = 2")
        .execute(&mut connection)
        .await
        .unwrap();
    let token_hash = digest(token);
    sqlx::query(
        "INSERT INTO computer_tokens (token_hash, computer_id, created_at) \
             VALUES (?, ?, 0)",
    )
    .bind(token_hash.as_slice())
    .bind(computer.to_string())
    .execute(&mut connection)
    .await
    .unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn opening_a_version_two_database_keeps_paired_computers_active() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let computer = Id::new();
    version_two_database(&home.db_path(), "paired-token", computer).await;

    let identity = Identity::open(&home).await.unwrap();

    assert_eq!(
        identity
            .authenticate_computer("paired-token")
            .await
            .unwrap(),
        Some(computer),
        "a token written before schema version 3 still authenticates"
    );
    let finalized: i64 = sqlx::query_scalar("SELECT finalized FROM computer_tokens")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(finalized, 1, "the migration marks old tokens final");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_writers_wait_for_the_database_instead_of_erroring() {
    let (_dir, _home, identity) = identity().await;

    // The pool holds two connections, and eight writers start at once. A
    // slow disk without a busy timeout turns that into SQLITE_BUSY
    // ("database is locked") instead of a wait; this is the shape CI caught
    // in the claim race.
    for round in 0..12_i64 {
        let now = 1_000_000 + round * 1_000;
        let machines: Vec<String> = (0..8).map(|index| format!("machine-{index}")).collect();
        let tokens: Vec<String> = (0..8)
            .map(|index| format!("token-{round}-{index}"))
            .collect();
        let polls: Vec<String> = (0..8)
            .map(|index| format!("poll-{round}-{index}"))
            .collect();
        let sources: Vec<String> = (0..8)
            .map(|index| format!("source-{round}-{index}"))
            .collect();
        let starts = futures_util::future::join_all((0..8).map(|index| {
            identity.test_begin_pairing_from_at(
                now,
                &sources[index],
                &machines[index],
                "/ws",
                &tokens[index],
                &polls[index],
            )
        }))
        .await;
        let starts: Vec<_> = starts
            .into_iter()
            .map(|start| start.expect("a concurrent start must wait, not fail"))
            .collect();

        let owners: Vec<Id> = (0..8).map(|_| Id::new()).collect();
        let computers: Vec<Id> = (0..8).map(|_| Id::new()).collect();
        let reservations =
            futures_util::future::join_all(starts.iter().zip(&owners).zip(&computers).map(
                |((start, owner), computer)| {
                    identity.test_reserve_pairing_at(now, &start.code, *owner, *computer)
                },
            ))
            .await;
        for reservation in reservations {
            assert!(
                reservation.expect("a concurrent reserve must wait, not fail"),
                "every owner gets its own code"
            );
        }
        for (owner, computer) in owners.iter().zip(&computers) {
            assert!(
                identity
                    .release_pairing(*owner, *computer)
                    .await
                    .expect("a concurrent release must wait, not fail")
            );
        }
        // Released rows become waiting again; clear the queue so the next
        // round exercises the same six writers, not the global cap.
        sqlx::query("DELETE FROM computer_codes")
            .execute(pool(&identity))
            .await
            .unwrap();
    }

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_codes")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert!(rows <= MAX_PENDING_PAIRINGS, "the store stayed bounded");
    assert!(
        identity.pairing_claims().await.unwrap().is_empty(),
        "released claims leave nothing behind"
    );
}
#[tokio::test]
async fn a_local_ticket_is_stored_as_a_digest_and_works_once() {
    let (_dir, _home, identity) = identity().await;
    let owner = Id::new();
    identity
        .remember_local_ticket("ticket-one", owner, Duration::from_secs(600))
        .await
        .unwrap();

    let hashes: Vec<Vec<u8>> = sqlx::query_scalar("SELECT ticket_hash FROM computer_tickets")
        .fetch_all(pool(&identity))
        .await
        .unwrap();
    assert_eq!(hashes.len(), 1);
    assert_eq!(hashes[0].len(), 32, "the database keeps a digest");
    assert!(
        !hashes[0]
            .windows(b"ticket-one".len())
            .any(|window| window == b"ticket-one"),
        "the plaintext never reaches the database"
    );

    assert_eq!(
        identity
            .claim_local_ticket("ticket-one")
            .await
            .unwrap()
            .map(|(owner, _hash)| owner),
        Some(owner)
    );
    assert_eq!(
        identity.claim_local_ticket("ticket-one").await.unwrap(),
        None,
        "a ticket works once"
    );
}

#[tokio::test]
async fn an_expired_local_ticket_is_not_claimable() {
    let (_dir, _home, identity) = identity().await;
    identity
        .remember_local_ticket("stale", Id::new(), Duration::ZERO)
        .await
        .unwrap();

    assert_eq!(identity.claim_local_ticket("stale").await.unwrap(), None);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tickets")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(rows, 0, "an expired ticket is deleted when it is tried");
}

#[tokio::test]
async fn clearing_tickets_forgets_them_and_a_recorded_token_authenticates() {
    let (_dir, _home, identity) = identity().await;
    let computer = Id::new();
    identity
        .remember_local_ticket("ticket", Id::new(), Duration::from_secs(600))
        .await
        .unwrap();
    identity.clear_local_tickets().await.unwrap();
    assert_eq!(identity.claim_local_ticket("ticket").await.unwrap(), None);

    identity
        .record_computer_token(computer, "credential")
        .await
        .unwrap();
    assert_eq!(
        identity.authenticate_computer("credential").await.unwrap(),
        Some(computer)
    );
    identity.forget_computer_token("credential").await.unwrap();
    assert_eq!(
        identity.authenticate_computer("credential").await.unwrap(),
        None
    );
}

#[tokio::test]
async fn the_admin_is_known_once_it_joins() {
    let (_dir, _home, identity) = identity().await;
    assert_eq!(identity.owner_account().await.unwrap(), None);

    let (account, _token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    assert_eq!(identity.owner_account().await.unwrap(), Some(account));
}
#[tokio::test]
async fn issuing_keeps_at_most_eight_unused_tickets_per_owner() {
    let (_dir, _home, identity) = identity().await;
    let owner = Id::new();
    let mut tickets = Vec::new();
    for number in 0..(MAX_LOCAL_TICKETS_PER_OWNER + 2) {
        let ticket = format!("ticket-{number}");
        identity
            .remember_local_ticket(&ticket, owner, Duration::from_secs(600))
            .await
            .unwrap();
        tickets.push(ticket);
    }

    let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tickets WHERE owner = ?")
        .bind(owner.to_string().into_bytes())
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(held, MAX_LOCAL_TICKETS_PER_OWNER);
    assert_eq!(
        identity.claim_local_ticket(&tickets[0]).await.unwrap(),
        None,
        "the oldest unused ticket is dropped"
    );
    assert!(
        identity
            .claim_local_ticket(tickets.last().unwrap())
            .await
            .unwrap()
            .is_some(),
        "the newest ticket works"
    );
}

#[tokio::test]
async fn issuing_and_claiming_drop_expired_tickets() {
    let (_dir, _home, identity) = identity().await;
    let owner = Id::new();
    sqlx::query(
        "INSERT INTO computer_tickets (ticket_hash, owner, created_at, expires_at) \
             VALUES (?, ?, 0, 0)",
    )
    .bind(digest("stale-ticket").as_slice())
    .bind(owner.to_string().into_bytes())
    .execute(pool(&identity))
    .await
    .unwrap();

    identity
        .remember_local_ticket("fresh-ticket", owner, Duration::from_secs(600))
        .await
        .unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tickets")
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(rows, 1, "an issue drops what already expired");
    assert_eq!(
        identity.claim_local_ticket("stale-ticket").await.unwrap(),
        None
    );
}

#[tokio::test]
async fn revoking_forgets_claims_and_waiting_rows_for_its_token() {
    let (_dir, _home, identity) = identity().await;
    let first = identity
        .begin_pairing("laptop", "/ws", "shared-token", "poll-one")
        .await
        .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    assert!(
        identity
            .reserve_pairing(&first.code, owner, computer)
            .await
            .unwrap()
    );
    assert!(identity.finalize_pairing(owner, computer).await.unwrap());

    // The same machine starts another pairing with the token it already
    // holds; approving it after revocation must not restore the old token.
    let waiting = identity
        .begin_pairing("laptop", "/ws", "shared-token", "poll-two")
        .await
        .unwrap();

    assert!(identity.revoke_computer(computer).await.unwrap());
    assert_eq!(
        identity
            .authenticate_computer("shared-token")
            .await
            .unwrap(),
        None
    );
    assert_eq!(identity.pairing_claims().await.unwrap(), Vec::new());
    assert_eq!(
        identity.pairing_request(&waiting.code).await.unwrap(),
        None,
        "a waiting row carrying the revoked token is gone"
    );
    assert!(
        !identity.revoke_computer(computer).await.unwrap(),
        "a second revoke is idempotent"
    );
}

#[tokio::test]
async fn a_device_login_becomes_the_approvers_session_once() {
    let (_dir, _home, identity) = identity().await;
    let (owner, _session) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let started = start_device_login(&identity, "", "laptop", "cli-token", "poll-secret").await;
    assert_eq!(
        identity
            .device_login(&started.device, "poll-secret")
            .await
            .unwrap(),
        Some(DeviceLoginState::Pending)
    );

    let command = Id::new();
    let approved = identity
        .approve_device_login(&started.code, owner.id, command)
        .await
        .unwrap();
    assert_eq!(approved, owner);
    assert_eq!(
        identity
            .device_login(&started.device, "poll-secret")
            .await
            .unwrap(),
        Some(DeviceLoginState::Approved {
            account: owner.clone()
        })
    );
    assert_eq!(
        identity.authenticate("cli-token").await.unwrap(),
        Some(owner.clone()),
        "the CLI now holds an ordinary session token"
    );
    assert_eq!(
        identity.device_login_by_command(command).await.unwrap(),
        Some(owner.clone()),
        "a retry can find the account its command already bound"
    );

    // The code and the command are single-use; the token is never rebound.
    assert!(matches!(
        identity
            .approve_device_login(&started.code, owner.id, Id::new())
            .await,
        Err(IdentityError::InvalidDeviceCode)
    ));
    assert!(matches!(
        identity
            .approve_device_login("ZZZZ-ZZZZ", owner.id, Id::new())
            .await,
        Err(IdentityError::InvalidDeviceCode)
    ));
    assert_eq!(
        identity
            .device_login(&started.device, "wrong-secret")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_device_login_preview_names_the_terminal_until_the_code_is_used() {
    let (_dir, _home, identity) = identity().await;
    let (owner, _session) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let started =
        start_device_login(&identity, "", "pluto · pts-2", "cli-token", "poll-secret").await;

    let preview = identity
        .device_login_preview(&started.code)
        .await
        .unwrap()
        .expect("a usable code describes its terminal");
    assert_eq!(preview.client, "pluto · pts-2");
    assert!(
        preview.expires_in <= PAIRING_TTL_SECS as u64
            && preview.expires_in + 5 >= PAIRING_TTL_SECS as u64,
        "the answer states the code's lifetime: {}",
        preview.expires_in
    );

    // Reading changes nothing: the code survives being described, however the
    // User types it, and a wrong guess only gets the same empty answer.
    assert!(
        identity
            .device_login_preview(&started.code.to_lowercase())
            .await
            .unwrap()
            .is_some(),
        "the code is read the way it was printed"
    );
    assert!(
        identity
            .device_login_preview("ZZZZ-ZZZZ")
            .await
            .unwrap()
            .is_none()
    );

    identity
        .approve_device_login(&started.code, owner.id, Id::new())
        .await
        .unwrap();
    assert!(
        identity
            .device_login_preview(&started.code)
            .await
            .unwrap()
            .is_none(),
        "a claimed code describes nothing"
    );
}

#[tokio::test]
async fn a_device_login_preview_reads_nothing_the_code_would_spend() {
    let (_dir, _home, identity) = identity().await;
    let started = start_device_login(&identity, "", "laptop", "cli-token", "poll-secret").await;

    // Reading the code is not an attempt: neither the try counter nor the
    // record of a command moves, so asking twice costs the User nothing.
    for _ in 0..3 {
        assert!(
            identity
                .device_login_preview(&started.code)
                .await
                .unwrap()
                .is_some()
        );
    }
    let tries: i64 = sqlx::query_scalar("SELECT tries FROM device_logins WHERE code_hash = ?")
        .bind(neha_space::test_support::identity::digest(
            &started.code.replace('-', ""),
        ))
        .fetch_one(pool(&identity))
        .await
        .unwrap();
    assert_eq!(tries, 0, "a read leaves the attempt counter alone");
    let recorded: i64 =
        sqlx::query_scalar("SELECT count(*) FROM device_logins WHERE command IS NOT NULL")
            .fetch_one(pool(&identity))
            .await
            .unwrap();
    assert_eq!(recorded, 0, "a read records no command");

    // An expired code describes nothing, and says so the way an unknown one
    // does, so a guess learns only that it guessed wrong.
    sqlx::query("UPDATE device_logins SET expires_at = 0")
        .execute(pool(&identity))
        .await
        .unwrap();
    assert!(
        identity
            .device_login_preview(&started.code)
            .await
            .unwrap()
            .is_none(),
        "an expired code describes nothing"
    );
}

#[tokio::test]
async fn a_declined_device_login_answers_everyone_once() {
    let (_dir, _home, identity) = identity().await;
    let (owner, _session) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let started = start_device_login(&identity, "", "laptop", "cli-token", "poll-secret").await;

    let command = Id::new();
    identity
        .deny_device_login(&started.code, command)
        .await
        .unwrap();

    // The terminal learns the answer on its next poll, and the account that
    // would have been is never asked to sign in.
    assert_eq!(
        identity
            .device_login(&started.device, "poll-secret")
            .await
            .unwrap(),
        Some(DeviceLoginState::Denied)
    );
    assert!(
        identity
            .device_login_preview(&started.code)
            .await
            .unwrap()
            .is_none(),
        "a declined code describes nothing"
    );

    // A declined code admits nothing, by either route, and describes itself
    // the way an unknown code does.
    assert!(matches!(
        identity
            .approve_device_login(&started.code, owner.id, Id::new())
            .await,
        Err(IdentityError::InvalidDeviceCode)
    ));
    assert!(matches!(
        identity.deny_device_login(&started.code, Id::new()).await,
        Err(IdentityError::InvalidDeviceCode)
    ));

    // The denial is replayable: a lost answer is answered again, for the same
    // command and code only.
    assert!(
        identity
            .device_denial_for_command(command, &started.code)
            .await
            .unwrap()
    );
    assert!(
        !identity
            .device_denial_for_command(Id::new(), &started.code)
            .await
            .unwrap()
    );
    assert!(
        !identity
            .device_denial_for_command(command, "ZZZZ-ZZZZ")
            .await
            .unwrap()
    );

    // Once the code expires, the poll answers as gone rather than denied, so
    // the terminal stops for the reason its own clock gives.
    sqlx::query("UPDATE device_logins SET expires_at = 0")
        .execute(pool(&identity))
        .await
        .unwrap();
    assert_eq!(
        identity
            .device_login(&started.device, "poll-secret")
            .await
            .unwrap(),
        None,
        "an expired decision is a gone login"
    );
}

#[tokio::test]
async fn a_device_login_token_already_in_use_does_not_claim_its_code() {
    let (_dir, _home, identity) = identity().await;
    let (owner, _session) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let first = start_device_login(&identity, "", "laptop", "shared-token", "poll-one").await;
    let second = start_device_login(&identity, "", "desktop", "shared-token", "poll-two").await;
    identity
        .approve_device_login(&first.code, owner.id, Id::new())
        .await
        .unwrap();

    assert!(matches!(
        identity
            .approve_device_login(&second.code, owner.id, Id::new())
            .await,
        Err(IdentityError::TokenTaken)
    ));
    assert_eq!(
        identity
            .device_login(&second.device, "poll-two")
            .await
            .unwrap(),
        Some(DeviceLoginState::Pending),
        "a refused token leaves the second code usable"
    );
}

#[tokio::test]
async fn a_device_login_start_drops_expired_rows_and_bounds_the_queue() {
    let (_dir, _home, identity) = identity().await;
    let first = start_device_login(&identity, "", "laptop", "token-one", "poll-one").await;
    // Expire the only waiting row, then start enough to reach the cap: the
    // expired row must not count and must not answer a poll.
    sqlx::query("UPDATE device_logins SET expires_at = 0 WHERE device_id = ?")
        .bind(&first.device)
        .execute(pool(&identity))
        .await
        .unwrap();
    for index in 0..MAX_PENDING_PAIRINGS {
        start_device_login(
            &identity,
            &format!("source-{index}"),
            "laptop",
            &format!("token-{index}"),
            &format!("poll-{index}"),
        )
        .await;
    }
    assert!(
        matches!(
            identity
                .begin_device_login(
                    "final-source",
                    "desktop",
                    &neha_space::test_support::identity::digest("one-too-many"),
                    &neha_space::test_support::identity::digest("poll-too-many"),
                )
                .await,
            Err(IdentityError::TooManyPending)
        ),
        "the waiting queue is bounded"
    );
    assert_eq!(
        identity
            .device_login(&first.device, "poll-one")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn an_invitation_is_claimed_once_and_released_when_a_join_fails() {
    let (_dir, _home, identity) = identity().await;
    let (owner, _token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let (invitation, secret) = identity
        .create_invitation(Id::new(), owner.id)
        .await
        .unwrap();
    assert_eq!(identity.invitations().await.unwrap(), vec![invitation]);

    let first = Id::new();
    assert!(
        identity
            .reserve_invitation(&secret.clone().unwrap(), first)
            .await
            .unwrap(),
        "one join claims the link"
    );
    assert!(
        !identity
            .reserve_invitation(&secret.clone().unwrap(), Id::new())
            .await
            .unwrap(),
        "a second join cannot claim the same link"
    );
    assert_eq!(identity.invitation_claims().await.unwrap(), vec![first]);

    // A join that fails before the account exists releases the claim.
    identity.release_invitation(first).await.unwrap();
    assert!(identity.invitation_claims().await.unwrap().is_empty());
    let second = Id::new();
    assert!(
        identity
            .reserve_invitation(&secret.clone().unwrap(), second)
            .await
            .unwrap(),
        "a released link admits one User again"
    );
    identity.finalize_invitation(second).await.unwrap();
    assert!(
        identity.invitations().await.unwrap().is_empty(),
        "a finished join leaves no pending invitation"
    );
    assert!(
        !identity
            .reserve_invitation(&secret.clone().unwrap(), Id::new())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_device_login_source_waits_with_at_most_two_rows() {
    let (_dir, _home, identity) = identity().await;
    for index in 0..MAX_PENDING_PER_SOURCE {
        start_device_login(
            &identity,
            "one-source",
            "laptop",
            &format!("token-{index}"),
            &format!("poll-{index}"),
        )
        .await;
    }
    assert!(
        matches!(
            identity
                .begin_device_login(
                    "one-source",
                    "laptop",
                    &digest("one-too-many"),
                    &digest("poll-too-many"),
                )
                .await,
            Err(IdentityError::TooManyPending)
        ),
        "one source cannot fill the waiting queue"
    );
    // Another source still has room.
    start_device_login(&identity, "other-source", "desktop", "token-ok", "poll-ok").await;
}

#[tokio::test]
async fn an_expired_invitation_admits_no_one() {
    let (_dir, _home, identity) = identity().await;
    let (owner, _token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let created_at = now_microseconds() - (INVITATION_TTL_SECS + 1) * 1_000_000;
    let (_invitation, secret) = identity
        .test_create_invitation_at(Id::new(), created_at, owner.id)
        .await
        .unwrap();

    assert!(
        !identity
            .reserve_invitation(&secret.clone().unwrap(), Id::new())
            .await
            .unwrap()
    );
    assert!(identity.invitations().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_role_is_kept_in_the_account_row_and_brought_in_step_with_the_record() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    assert_eq!(owner.role, Role::Owner);
    assert!(owner.is_admin);

    let member_id = Id::new();
    let (member, _member_token) = identity
        .create_invited(member_id, "Eve", "correct horse battery")
        .await
        .unwrap();
    assert_eq!(member.role, Role::Member);
    assert!(!member.is_admin);

    assert!(identity.set_role(member_id, Role::Admin).await.unwrap());
    let signed_in = identity
        .authenticate(
            &identity
                .login("Eve", "correct horse battery")
                .await
                .unwrap()
                .1,
        )
        .await
        .unwrap()
        .expect("the Member signs in");
    assert_eq!(signed_in.role, Role::Admin);
    assert!(signed_in.is_admin);

    // The record decides; a start syncs an account that fell behind.
    assert_eq!(
        identity
            .sync_roles(&[(owner.id, Role::Owner), (member_id, Role::Member)])
            .await
            .unwrap(),
        1,
        "only the changed account is written"
    );
    let synced = identity
        .authenticate(
            &identity
                .login("Eve", "correct horse battery")
                .await
                .unwrap()
                .1,
        )
        .await
        .unwrap()
        .expect("the Member still signs in");
    assert_eq!(synced.role, Role::Member);

    // A forgotten account is no longer a way to sign in.
    identity.forget_account(member_id).await.unwrap();
    assert!(
        identity
            .login("Eve", "correct horse battery")
            .await
            .is_err()
    );
    assert!(identity.authenticate(&token).await.unwrap().is_some());
}

#[tokio::test]
async fn a_client_lists_and_ends_its_own_sessions() {
    let (_dir, _home, identity) = identity().await;
    let (owner, owner_token) = identity
        .create_owner_with(
            "Ada",
            "correct horse battery",
            neha_space::identity::SessionClient::new("cli", "laptop"),
        )
        .await
        .unwrap();
    let neha_space::identity::Login::Session {
        token: browser_token,
        ..
    } = identity
        .login_with(
            "Ada",
            "correct horse battery",
            neha_space::identity::SessionClient::new("browser", "Firefox"),
        )
        .await
        .unwrap()
    else {
        panic!("an account without an Authenticator signs in with the password");
    };
    let owner_session = identity
        .authenticate_session(&owner_token)
        .await
        .unwrap()
        .expect("the token signs in")
        .session;
    let browser_session = identity
        .authenticate_session(&browser_token)
        .await
        .unwrap()
        .expect("the token signs in")
        .session;
    assert_eq!(
        (owner_session.kind.as_str(), owner_session.name.as_str()),
        ("cli", "laptop")
    );
    assert_eq!(browser_session.kind, "browser");

    let sessions = identity.sessions(owner.id).await.unwrap();
    assert_eq!(sessions.len(), 2, "both clients are listed");
    assert!(
        sessions
            .iter()
            .any(|session| session.id == owner_session.id),
        "the creating client's session is listed"
    );

    // Another account cannot end this account's session.
    let (stranger, stranger_token) = identity
        .create_invited(Id::new(), "Eve", "correct horse battery")
        .await
        .unwrap();
    let stranger_session = identity
        .authenticate_session(&stranger_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    let refused = identity
        .revoke_session_for_command(
            Id::new(),
            "one",
            stranger.id,
            stranger_session.id,
            owner_session.id,
        )
        .await;
    assert!(matches!(refused, Err(IdentityError::SessionNotFound)));

    // The command's answer records the removal; a retry answers it again
    // without treating a repeat as a missing session.
    let command = Id::new();
    let answer = identity
        .revoke_session_for_command(
            command,
            "two",
            owner.id,
            owner_session.id,
            browser_session.id,
        )
        .await
        .unwrap();
    assert_eq!(answer["revoked"], true);
    let retry = identity
        .revoke_session_for_command(
            command,
            "two",
            owner.id,
            owner_session.id,
            browser_session.id,
        )
        .await
        .unwrap();
    assert_eq!(retry, answer);
    assert!(
        !identity
            .end_session(owner.id, browser_session.id)
            .await
            .unwrap()
    );
    assert_eq!(
        identity.sessions(owner.id).await.unwrap().len(),
        1,
        "the other client stays signed in"
    );
    assert!(
        identity
            .authenticate(&browser_token)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_session_ends_when_it_is_idle_or_old_enough() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    assert!(identity.authenticate(&token).await.unwrap().is_some());

    // An idle session ends at the last request it made, and its row goes.
    let now = neha::time::Timestamp::now().as_microseconds();
    set_session_times(&identity, now - SESSION_IDLE_TTL_SECS * 1_000_000 - 1, None).await;
    assert!(identity.authenticate(&token).await.unwrap().is_none());
    assert_eq!(session_rows(&identity).await, 0, "the expired row is gone");

    // A session signed in long enough ago ends whatever it did since, and
    // every reader refuses it before it acts. Each reader that deletes gets
    // its own aged session, so a reader that lost the check fails here.
    let window = aged_session(&identity, now).await;
    assert!(
        identity.sessions(owner.id).await.unwrap().is_empty(),
        "the list the User reads skips it"
    );
    assert!(
        !identity
            .live_session_ids()
            .await
            .unwrap()
            .contains(&window.session)
    );
    assert!(
        !identity
            .session_exists(owner.id, window.session)
            .await
            .unwrap()
    );
    assert_eq!(session_rows(&identity).await, 1, "a read deletes nothing");

    let socket = aged_session(&identity, now).await;
    assert!(
        !identity
            .session_is_live(owner.id, socket.session)
            .await
            .unwrap(),
        "an open socket learns its session ran out"
    );
    assert_eq!(
        session_rows(&identity).await,
        1,
        "the socket's check deletes"
    );

    let http = aged_session(&identity, now).await;
    assert!(
        identity.authenticate(&http.token).await.unwrap().is_none(),
        "a token past its age signs in again"
    );
    assert_eq!(
        session_rows(&identity).await,
        1,
        "authentication deletes its own row"
    );
}

/// Signs a client in and makes its session old enough to end.
async fn aged_session(identity: &Identity, now: i64) -> AgedSession {
    let (_, token) = identity
        .login("Ada", "correct horse battery")
        .await
        .unwrap();
    let session: Id = sqlx::query_scalar::<_, String>(
        "SELECT id FROM sessions ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .fetch_one(pool(identity))
    .await
    .unwrap()
    .parse()
    .unwrap();
    sqlx::query("UPDATE sessions SET created_at = ? WHERE id = ?")
        .bind(now - SESSION_AGE_TTL_SECS * 1_000_000)
        .bind(session.to_string())
        .execute(pool(identity))
        .await
        .unwrap();

    AgedSession { session, token }
}

/// A session signed in past the age window, and the token that leads to it.
struct AgedSession {
    session: Id,
    token: String,
}

/// Sets the session's last-seen time, and its creation time when given.
async fn set_session_times(identity: &Identity, last_seen: i64, created_at: Option<i64>) {
    sqlx::query("UPDATE sessions SET last_seen = ?, created_at = COALESCE(?, created_at)")
        .bind(last_seen)
        .bind(created_at)
        .execute(pool(identity))
        .await
        .unwrap();
}

/// Counts the session rows the Space keeps.
async fn session_rows(identity: &Identity) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(pool(identity))
        .await
        .unwrap()
}

#[tokio::test]
async fn changing_a_password_ends_the_other_sessions() {
    let (_dir, _home, identity) = identity().await;
    let (owner, current_token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let (_other, other_token) = identity
        .login("Ada", "correct horse battery")
        .await
        .unwrap();
    let current = identity
        .authenticate_session(&current_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    let other = identity
        .authenticate_session(&other_token)
        .await
        .unwrap()
        .unwrap()
        .session;

    let command = Id::new();
    let answer = identity
        .change_password_for_command(
            command,
            "password-change",
            owner.id,
            current.id,
            "correct horse battery",
            "a much better password",
        )
        .await
        .unwrap();
    assert_eq!(answer["changed"], true);
    assert_eq!(answer["revoked"], serde_json::json!([other.id.to_string()]));
    assert!(
        identity.authenticate(&other_token).await.unwrap().is_none(),
        "the other session is gone"
    );
    assert!(
        identity
            .authenticate(&current_token)
            .await
            .unwrap()
            .is_some(),
        "the client that changed the password stays signed in"
    );
    assert!(
        identity
            .login("Ada", "correct horse battery")
            .await
            .is_err(),
        "the old password fails"
    );
    assert!(
        identity
            .login("Ada", "a much better password")
            .await
            .is_ok()
    );
    // A retry answers from the recorded answer instead of checking the old
    // password again, which would now fail.
    let retry = identity
        .change_password_for_command(
            command,
            "password-change",
            owner.id,
            current.id,
            "correct horse battery",
            "a much better password",
        )
        .await
        .unwrap();
    assert_eq!(retry, answer);

    // The wrong current password changes nothing.
    let wrong = identity
        .change_password_for_command(
            Id::new(),
            "another",
            owner.id,
            current.id,
            "not the password",
            "yet another password",
        )
        .await;
    assert!(matches!(wrong, Err(IdentityError::WrongPassword)));
    assert!(
        identity
            .login("Ada", "a much better password")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_session_removed_before_its_password_write_changes_nothing() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let caller = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;
    // The session passed the socket's admission check, then another command
    // ended it before its transaction took the write lock.
    assert!(identity.end_session(owner.id, caller.id).await.unwrap());

    let refused = identity
        .change_password_for_command(
            Id::new(),
            "late",
            owner.id,
            caller.id,
            "correct horse battery",
            "a much better password",
        )
        .await;
    assert!(matches!(refused, Err(IdentityError::SessionEnded)));
    assert!(
        identity.login("Ada", "correct horse battery").await.is_ok(),
        "the password did not change"
    );
}

#[tokio::test]
async fn a_session_removed_before_sign_out_everywhere_deletes_nothing() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let caller = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;
    identity
        .login("Ada", "correct horse battery")
        .await
        .unwrap();
    // The logout request authenticated, then another command ended its
    // session before this transaction ran.
    assert!(identity.end_session(owner.id, caller.id).await.unwrap());

    let refused = identity.end_all_sessions(owner.id, caller.id).await;
    assert!(matches!(refused, Err(IdentityError::SessionEnded)));
    assert_eq!(
        identity.sessions(owner.id).await.unwrap().len(),
        1,
        "the surviving session is not deleted by the stale logout"
    );
}

#[tokio::test]
async fn signing_out_everywhere_ends_every_session() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let caller = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;
    for _ in 0..3 {
        identity
            .login("Ada", "correct horse battery")
            .await
            .unwrap();
    }
    assert_eq!(identity.sessions(owner.id).await.unwrap().len(), 4);
    let revoked = identity
        .revoke_all_sessions_for_command(Id::new(), "all", owner.id, caller.id)
        .await
        .unwrap();
    assert_eq!(revoked["revoked"].as_array().unwrap().len(), 4);
    assert!(identity.sessions(owner.id).await.unwrap().is_empty());
    assert!(
        identity.login("Ada", "correct horse battery").await.is_ok(),
        "the password still signs a new client in"
    );
}

#[tokio::test]
async fn a_password_change_wins_against_a_sign_in_it_races() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let current = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;

    // Whatever order the two writes land in, no session may keep the old
    // password's authority: the change either refuses the sign-in that has not
    // committed yet or ends the session it minted. The login always presents
    // the password that is current when the round starts.
    let mut old_password = "correct horse battery".to_owned();
    for round in 0..20 {
        let new_password = format!("a password the change replaces {round}");
        let (login, changed) = tokio::join!(
            identity.login("Ada", &old_password),
            identity.change_password_for_command(
                Id::new(),
                "race",
                owner.id,
                current.id,
                &old_password,
                &new_password,
            ),
        );
        assert!(changed.is_ok(), "the change itself commits");
        if let Ok((_account, raced)) = login {
            assert!(
                identity.authenticate(&raced).await.unwrap().is_none(),
                "the sign-in that raced the change keeps no authority"
            );
        }
        old_password = new_password;
    }
}

fn now_microseconds() -> i64 {
    neha::time::Timestamp::now().as_microseconds()
}

#[tokio::test]
async fn a_passkey_sign_in_keeps_the_credential_it_saw() {
    let (_dir, _home, identity) = identity().await;
    let (account, _token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let signed_in = identity
        .authenticate_session(&_token)
        .await
        .unwrap()
        .expect("the owner's session is live");
    identity
        .add_passkey(
            account.id,
            signed_in.session.id,
            b"credential",
            "{\"state\":\"first\"}",
            None,
        )
        .await
        .unwrap();

    // The record is read inside the transaction, so the update sees the state
    // another sign-in left rather than the one the ceremony started with.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let watched = seen.clone();
    identity
        .finish_passkey_sign_in(
            account.id,
            b"credential",
            SessionClient::new("browser", "Chrome"),
            move |stored| {
                *watched.lock().unwrap() = stored.to_owned();
                Ok(Some("{\"state\":\"second\"}".to_owned()))
            },
        )
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), "{\"state\":\"first\"}");
    let stored = identity.passkeys(account.id).await.unwrap();
    assert_eq!(stored[0].1, "{\"state\":\"second\"}");

    // A credential the account no longer holds admits nothing, even though
    // the ceremony verified it.
    identity
        .remove_passkey(account.id, b"credential")
        .await
        .unwrap();
    let refused = identity
        .finish_passkey_sign_in(
            account.id,
            b"credential",
            SessionClient::new("browser", "Chrome"),
            |_| Ok(None),
        )
        .await;
    assert!(matches!(refused, Err(IdentityError::PasskeyMissing)));
}

#[tokio::test]
async fn passkey_names_are_optional_trimmed_and_bounded_in_unicode_characters() {
    assert_eq!(normalize_passkey_name(None).unwrap(), None);
    assert_eq!(normalize_passkey_name(Some(" \t ")).unwrap(), None);
    assert_eq!(
        normalize_passkey_name(Some("  Café 📱  ")).unwrap(),
        Some("Café 📱".to_owned())
    );
    let exact = "界".repeat(MAX_PASSKEY_NAME_CHARS);
    assert_eq!(
        normalize_passkey_name(Some(&exact)).unwrap(),
        Some(exact.clone())
    );
    for invalid in [
        "a\0b".to_owned(),
        "line\nbreak".to_owned(),
        "a\u{202E}b".to_owned(),
        "a\u{061C}b".to_owned(),
        "a\u{2066}b".to_owned(),
        "界".repeat(MAX_PASSKEY_NAME_CHARS + 1),
    ] {
        assert!(
            matches!(
                normalize_passkey_name(Some(&invalid)),
                Err(IdentityError::InvalidPasskeyName)
            ),
            "an unshowable name was accepted: {invalid:?}"
        );
    }
}

#[tokio::test]
async fn passkey_views_mark_the_current_session_and_count_only_live_bindings() {
    let (_dir, _home, identity) = identity().await;
    let (account, _password_token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let password = identity
        .authenticate_session(&_password_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    identity
        .add_passkey(
            account.id,
            password.id,
            b"credential",
            "{\"state\":\"one\"}",
            Some("  Phone  "),
        )
        .await
        .unwrap();
    identity
        .add_passkey(
            account.id,
            password.id,
            b"unused",
            "{\"state\":\"one\"}",
            None,
        )
        .await
        .unwrap();
    let first_token = identity
        .finish_passkey_sign_in(
            account.id,
            b"credential",
            SessionClient::new("browser", "Chrome"),
            |_| Ok(None),
        )
        .await
        .unwrap();
    let second_token = identity
        .finish_passkey_sign_in(
            account.id,
            b"credential",
            SessionClient::new("browser", "Firefox"),
            |_| Ok(None),
        )
        .await
        .unwrap();
    let first = identity
        .authenticate_session(&first_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    let second = identity
        .authenticate_session(&second_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    // A binding from another account cannot inflate this account's count.
    let (other, _) = identity
        .create_invited(Id::new(), "Grace", "correct horse battery")
        .await
        .unwrap();
    let now = now_microseconds();
    sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
         VALUES ('other-session', x'FF', ?, 'browser', 'Other', ?, ?, x'63726564656e7469616c')",
    )
    .bind(other.id.to_string())
    .bind(now)
    .bind(now)
    .execute(pool(&identity))
    .await
    .unwrap();
    let views = identity
        .test_passkey_views_at(account.id, first.id, now)
        .await
        .unwrap();
    let credential_id = URL_SAFE_NO_PAD.encode(b"credential");
    let used = views
        .iter()
        .find(|view| view.id == credential_id)
        .expect("the named credential is listed");
    assert_eq!(used.name.as_deref(), Some("Phone"));
    assert!(used.current_session, "the current session belongs to it");
    assert_eq!(
        used.session_count, 2,
        "both live sessions count, including this one"
    );
    let unused = views
        .iter()
        .find(|view| view.id == URL_SAFE_NO_PAD.encode(b"unused"))
        .expect("the unnamed credential is listed");
    assert_eq!(unused.name, None);
    assert!(!unused.current_session);
    assert_eq!(unused.session_count, 0);

    // Idle expiry removes one session from the count at the exact cutoff.
    sqlx::query("UPDATE sessions SET last_seen = ? WHERE id = ?")
        .bind(now - SESSION_IDLE_TTL_SECS * 1_000_000)
        .bind(second.id.to_string())
        .execute(pool(&identity))
        .await
        .unwrap();
    let views = identity
        .test_passkey_views_at(account.id, first.id, now)
        .await
        .unwrap();
    assert_eq!(
        views
            .iter()
            .find(|view| view.id == credential_id)
            .unwrap()
            .session_count,
        1
    );

    // Absolute age ends the remaining session even though it was just seen.
    sqlx::query("UPDATE sessions SET created_at = ? WHERE id = ?")
        .bind(now - SESSION_AGE_TTL_SECS * 1_000_000)
        .bind(first.id.to_string())
        .execute(pool(&identity))
        .await
        .unwrap();
    let views = identity
        .test_passkey_views_at(account.id, first.id, now)
        .await
        .unwrap();
    let used = views.iter().find(|view| view.id == credential_id).unwrap();
    assert!(
        !used.current_session,
        "an expired current session is not live"
    );
    assert_eq!(used.session_count, 0);
}

#[tokio::test]
async fn renaming_a_passkey_is_scoped_to_its_owner_and_normalizes_the_name() {
    let (_dir, _home, identity) = identity().await;
    let (owner, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let caller = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;
    let (other, other_token) = identity
        .create_invited(Id::new(), "Grace", "correct horse battery")
        .await
        .unwrap();
    let other_session = identity
        .authenticate_session(&other_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    identity
        .add_passkey(owner.id, caller.id, b"credential", "state", None)
        .await
        .unwrap();

    assert!(
        !identity
            .rename_passkey(other.id, other_session.id, b"credential", Some("Taken"))
            .await
            .unwrap(),
        "another account cannot rename the credential"
    );
    assert!(
        !identity
            .rename_passkey(owner.id, caller.id, b"missing", Some("Taken"))
            .await
            .unwrap(),
        "an absent credential is not renamed"
    );
    assert!(
        identity
            .rename_passkey(owner.id, caller.id, b"credential", Some("  Work phone  "))
            .await
            .unwrap()
    );
    let views = identity.passkey_views(owner.id, caller.id).await.unwrap();
    assert_eq!(views[0].name.as_deref(), Some("Work phone"));
    for invalid in [
        "a\0b".to_owned(),
        "a\u{202E}b".to_owned(),
        "x".repeat(MAX_PASSKEY_NAME_CHARS + 1),
    ] {
        assert!(matches!(
            identity
                .rename_passkey(owner.id, caller.id, b"credential", Some(&invalid))
                .await,
            Err(IdentityError::InvalidPasskeyName)
        ));
    }
    assert_eq!(
        identity.passkey_views(owner.id, caller.id).await.unwrap()[0]
            .name
            .as_deref(),
        Some("Work phone"),
        "a refused rename changes nothing"
    );
    assert!(
        identity
            .rename_passkey(owner.id, caller.id, b"credential", Some("  "))
            .await
            .unwrap()
    );
    assert_eq!(
        identity.passkey_views(owner.id, caller.id).await.unwrap()[0].name,
        None,
        "a blank name clears it"
    );
    assert!(identity.end_session(owner.id, caller.id).await.unwrap());
    assert!(matches!(
        identity
            .rename_passkey(owner.id, caller.id, b"credential", Some("Late"))
            .await,
        Err(IdentityError::SessionEnded)
    ));
}

#[tokio::test]
async fn a_revoked_session_cannot_add_a_passkey() {
    let (_dir, _home, identity) = identity().await;
    let (account, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let signed_in = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .expect("the owner's session is live");
    // The request was authorized, and the session ended before the write.
    assert!(
        identity
            .end_session(account.id, signed_in.session.id)
            .await
            .unwrap()
    );

    let refused = identity
        .add_passkey(
            account.id,
            signed_in.session.id,
            b"credential",
            "{\"state\":\"first\"}",
            None,
        )
        .await;

    assert!(matches!(refused, Err(IdentityError::SessionEnded)));
    assert!(identity.passkeys(account.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_account_holds_a_bounded_number_of_passkeys() {
    let (_dir, _home, identity) = identity().await;
    let (account, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let signed_in = identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .expect("the owner's session is live");
    for index in 0..neha_space::MAX_PASSKEYS {
        identity
            .add_passkey(
                account.id,
                signed_in.session.id,
                format!("credential-{index}").as_bytes(),
                "{\"state\":\"one\"}",
                None,
            )
            .await
            .unwrap();
    }
    let refused = identity
        .add_passkey(
            account.id,
            signed_in.session.id,
            b"one-more",
            "{\"state\":\"one\"}",
            None,
        )
        .await;

    assert!(matches!(refused, Err(IdentityError::PasskeyLimit)));
    assert_eq!(
        identity.passkeys(account.id).await.unwrap().len(),
        neha_space::MAX_PASSKEYS
    );
}

#[tokio::test]
async fn a_passkey_removal_ends_the_sessions_it_signed_in() {
    let (_dir, _home, identity) = identity().await;
    let (account, password_token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();
    let password_session = identity
        .authenticate_session(&password_token)
        .await
        .unwrap()
        .expect("the owner's session is live");
    identity
        .add_passkey(
            account.id,
            password_session.session.id,
            b"credential",
            "{\"state\":\"first\"}",
            None,
        )
        .await
        .unwrap();
    let passkey_token = identity
        .finish_passkey_sign_in(
            account.id,
            b"credential",
            SessionClient::new("browser", "Chrome"),
            |_| Ok(None),
        )
        .await
        .unwrap();
    assert!(
        identity
            .authenticate_session(&passkey_token)
            .await
            .unwrap()
            .is_some()
    );

    let passkey_session = identity
        .authenticate_session(&passkey_token)
        .await
        .unwrap()
        .unwrap()
        .session;
    let views = identity
        .passkey_views(account.id, passkey_session.id)
        .await
        .unwrap();
    assert!(views[0].current_session);
    assert_eq!(
        views[0].session_count, 1,
        "the count includes the current session"
    );
    let ended = identity
        .remove_passkey(account.id, b"credential")
        .await
        .unwrap()
        .expect("the credential was there");
    assert_eq!(ended.len(), 1);
    assert!(
        identity
            .authenticate_session(&passkey_token)
            .await
            .unwrap()
            .is_none()
    );
    // The session the passkey was added from signed in with the password, so
    // it stays.
    assert!(
        identity
            .authenticate_session(&password_token)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        identity
            .passkey_views(account.id, password_session.session.id)
            .await
            .unwrap()
            .is_empty(),
        "the removed credential leaves no count behind"
    );
}

#[tokio::test]
async fn removing_a_passkey_that_is_not_there_ends_nothing() {
    let (_dir, _home, identity) = identity().await;
    let (account, token) = identity
        .create_owner("Ada", "correct horse battery")
        .await
        .unwrap();

    assert!(
        identity
            .remove_passkey(account.id, b"never-registered")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        identity
            .authenticate_session(&token)
            .await
            .unwrap()
            .is_some()
    );
}
