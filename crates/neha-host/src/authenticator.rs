//! The Authenticator: a one-time code a User enters after the password.
//!
//! The Space gives a User's account a 160-bit seed, shown once as a QR code
//! and sealed at rest. An Authenticator app derives a six-digit code from the
//! seed and the time (RFC 6238, HMAC-SHA1, thirty seconds). A sign-in that
//! passed the password answers a short-lived challenge instead of a session,
//! and the challenge turns into a session only with a fresh code.
//!
//! The seed never enters the record, a log line, or an answer after the one
//! that shows it.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use neha::id::Id;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use tracing::warn;

use crate::passkey::Principal;
use neha_space::auth_state::{self, AuthStateBackend, unix_micros_now};
use neha_space::identity::SessionClient;

/// How long a code stays current, in seconds.
pub const PERIOD_SECS: u64 = 30;

/// The digits a code carries.
pub const DIGITS: usize = 6;

/// How many periods either side of now a code MAY come from, for a clock
/// that drifts.
pub const SKEW_STEPS: u64 = 1;

/// How long a sign-in challenge waits for its code.
pub const CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);

/// The codes a challenge or a confirmation accepts before it is void.
pub const MAX_CODE_TRIES: u8 = 5;

/// The most challenges one account may hold at once; an older one gives way.
pub const MAX_CHALLENGES_PER_ACCOUNT: usize = 8;

/// The bytes of a seed.
const SEED_BYTES: usize = 20;

/// The bytes of a challenge identifier.
const CHALLENGE_BYTES: usize = 32;

const BASE32: &data_encoding::Encoding = &data_encoding::BASE32_NOPAD;

/// A pending second step: the password checked out, the code has not.
#[derive(Serialize, Deserialize)]
pub struct Challenge {
    /// The account whose password checked out.
    pub account: Principal,
    /// The client the session will name.
    pub client: SessionClient,
    /// The password hash the password was checked against; a password change
    /// voids the challenge.
    pub password_hash: String,
    /// The confirmed seed's sealed bytes at issue; a reset or a new
    /// enrollment voids the challenge.
    pub sealed: Vec<u8>,
    /// The normalized sign-in identifier the password was checked against on a
    /// Hosted Deployment; an address change voids the challenge.
    #[serde(default)]
    identifier: Option<String>,
    /// The codes tried so far.
    tries: u8,
    /// Whether a code matched and the sign-in is finishing, so a second
    /// request with the same code waits rather than earns a session.
    settling: bool,
    expires_at: i64,
}

/// What a live challenge names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The account whose password checked out.
    pub account: Principal,
    /// The client the session will name.
    pub client: SessionClient,
    /// The password hash the password was checked against.
    pub password_hash: String,
    /// The confirmed seed's sealed bytes at issue.
    pub sealed: Vec<u8>,
    /// The sign-in identifier the password was checked against, when the
    /// Deployment signs in by email.
    pub identifier: Option<String>,
}

/// The challenges waiting for a code, and the confirmation attempts each
/// account made.
pub struct Challenges {
    state: Arc<dyn AuthStateBackend>,
    scope: String,
}

impl Challenges {
    /// Builds the process-local challenge store.
    pub fn with_backend(state: Arc<dyn AuthStateBackend>, scope: impl Into<String>) -> Self {
        Self {
            state,
            scope: scope.into(),
        }
    }

    /// Holds a second step for the account and returns its identifier.
    ///
    /// `identifier` is the normalized sign-in identifier the password was
    /// checked against on a Hosted Deployment, so a later address change voids
    /// the challenge. A username deployment passes `None`.
    pub async fn issue(
        &self,
        account: Principal,
        client: SessionClient,
        password_hash: String,
        sealed: Vec<u8>,
        identifier: Option<String>,
    ) -> String {
        let mut id = [0_u8; CHALLENGE_BYTES];
        rand::rng().fill_bytes(&mut id);
        let id = URL_SAFE_NO_PAD.encode(id);
        let kind = self.kind();
        let account_id = account.id;
        let challenge = Challenge {
            account,
            client,
            password_hash,
            sealed,
            identifier,
            tries: 0,
            settling: false,
            expires_at: unix_micros_now()
                + i64::try_from(CHALLENGE_TTL.as_micros()).unwrap_or(i64::MAX),
        };
        if let Ok(mut held) = self.state.entries(&kind).await {
            // A password that checks out earns a challenge every time, so one
            // account's live challenges are bounded; the oldest gives way.
            held.retain(|(_, stored)| {
                serde_json::from_slice::<Challenge>(&stored.value)
                    .is_ok_and(|held| held.account.id == account_id)
            });
            held.sort_by_key(|(_, stored)| stored.expires_at);
            let excess = held.len().saturating_sub(MAX_CHALLENGES_PER_ACCOUNT - 1);
            for (stale, _) in held.into_iter().take(excess) {
                let _ = self.state.remove(&kind, &stale).await;
            }
        }
        if let Err(error) = self.store(&kind, &id, &challenge).await {
            tracing::warn!(
                target: "neha::identity",
                event = "identity.authenticator.challenge_failed",
                error = %error,
                "an Authenticator challenge could not be held"
            );
        }
        id
    }

    /// Returns what a live, unsettled challenge names, without settling it.
    pub async fn peek(&self, id: &str) -> Option<Waiting> {
        let challenge = self.load(id).await?;
        (challenge.expires_at > unix_micros_now() && !challenge.settling)
            .then(|| waiting(&challenge))
    }

    /// Settles a challenge in one step, so two requests presenting the same
    /// code earn one session between them.
    ///
    /// `verify` decides. A pass marks the challenge as settling and hands
    /// back what it names; the caller then [`remove`](Self::remove)s it once
    /// the session exists, or [`spend`](Self::spend)s it when the code's step
    /// was already taken. A fail counts against the challenge and forgets it
    /// when it is spent.
    pub async fn complete(
        &self,
        id: &str,
        verify: impl FnOnce() -> bool + Send,
    ) -> Option<Waiting> {
        let mut challenge = self.load(id).await?;
        if challenge.expires_at <= unix_micros_now() || challenge.settling {
            return None;
        }
        let kind = self.kind();
        let previous = serde_json::to_vec(&challenge).ok()?;
        if verify() {
            challenge.settling = true;
            if self.update(&kind, id, &previous, &challenge).await {
                return Some(waiting(&challenge));
            }
            return None;
        }
        challenge.tries = challenge.tries.saturating_add(1);
        if challenge.tries >= MAX_CODE_TRIES {
            challenge.settling = true;
            if self.update(&kind, id, &previous, &challenge).await {
                let _ = self.state.remove(&kind, id).await;
            }
            return None;
        }
        self.update(&kind, id, &previous, &challenge).await;
        None
    }

    /// Lets a settled challenge take codes again: the code it matched was
    /// one the Space already took, so it counts like a wrong one.
    pub async fn spend(&self, id: &str) {
        let Some(mut challenge) = self.load(id).await else {
            return;
        };
        if !challenge.settling {
            return;
        }
        let kind = self.kind();
        let Ok(previous) = serde_json::to_vec(&challenge) else {
            return;
        };
        challenge.settling = false;
        challenge.tries = challenge.tries.saturating_add(1);
        if challenge.tries >= MAX_CODE_TRIES {
            challenge.settling = true;
            if self.update(&kind, id, &previous, &challenge).await {
                let _ = self.state.remove(&kind, id).await;
            }
        } else {
            let _ = self.update(&kind, id, &previous, &challenge).await;
        }
    }

    /// Forgets a challenge, as a sign-in that changed under it does.
    pub async fn remove(&self, id: &str) {
        if self.load(id).await.is_none() {
            return;
        }
        let _ = self.state.remove(&self.kind(), id).await;
    }

    /// Reserves one confirmation attempt for an account, counting it before
    /// the code is checked, so two requests cannot both pass a full bucket.
    ///
    /// Attempts older than fifteen minutes are dropped first, so a full
    /// allowance opens again on its own; a success clears them.
    pub async fn reserve_confirmation(&self, account: Id) -> bool {
        self.state
            .reserve_rate(
                &format!("authenticator-confirmation:{}", self.scope),
                &account.to_string(),
                15 * 60,
                u32::from(MAX_CODE_TRIES),
                usize::MAX,
                unix_micros_now(),
            )
            .await
            .is_ok_and(|permit| permit.allowed)
    }

    /// Forgets an account's confirmation attempts, as a success does.
    pub async fn clear_confirmation(&self, account: Id) {
        let _ = self
            .state
            .clear_rate(
                &format!("authenticator-confirmation:{}", self.scope),
                &account.to_string(),
            )
            .await;
    }

    async fn load(&self, id: &str) -> Option<Challenge> {
        let bytes = self.state.get(&self.kind(), id).await.ok()?;
        serde_json::from_slice(&bytes?).ok()
    }

    async fn store(&self, kind: &str, id: &str, challenge: &Challenge) -> Result<(), String> {
        let bytes = serde_json::to_vec(challenge).map_err(|error| error.to_string())?;
        self.state
            .put(kind, id, bytes, challenge.expires_at)
            .await
            .map_err(|error| error.to_string())
    }

    async fn update(&self, kind: &str, id: &str, previous: &[u8], challenge: &Challenge) -> bool {
        let Ok(bytes) = serde_json::to_vec(challenge) else {
            return false;
        };
        self.state
            .update(kind, id, previous, bytes, challenge.expires_at)
            .await
            .unwrap_or(false)
    }

    fn kind(&self) -> String {
        format!("authenticator:{}", self.scope)
    }
}

impl Default for Challenges {
    fn default() -> Self {
        Self::with_backend(auth_state::local(), "space")
    }
}

fn waiting(challenge: &Challenge) -> Waiting {
    Waiting {
        account: challenge.account.clone(),
        client: challenge.client.clone(),
        password_hash: challenge.password_hash.clone(),
        sealed: challenge.sealed.clone(),
        identifier: challenge.identifier.clone(),
    }
}

/// A new seed, and the code an Authenticator shows for it right now.
pub fn seed() -> [u8; SEED_BYTES] {
    let mut seed = [0_u8; SEED_BYTES];
    rand::rng().fill_bytes(&mut seed);
    seed
}

/// The seed as an Authenticator takes it by hand.
pub fn base32(seed: &[u8]) -> String {
    BASE32.encode(seed)
}

/// The URI a QR code carries to add the seed to an Authenticator.
pub fn otpauth_uri(display_name: &str, secret: &str) -> String {
    format!(
        "otpauth://totp/{}?secret={secret}&issuer=Neha&algorithm=SHA1&digits={DIGITS}&period={PERIOD_SECS}",
        encode_label(display_name)
    )
}

/// The code for a seed at a Unix time.
pub fn code(seed: &[u8], unix: u64) -> String {
    let counter = unix / PERIOD_SECS;
    let mut mac = Hmac::<Sha1>::new_from_slice(seed).expect("HMAC takes a key of any length");
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    let code = binary % 10_u32.pow(u32::try_from(DIGITS).unwrap_or(6));
    format!("{code:0DIGITS$}")
}

/// The time step a code matches at a Unix time, within the clock skew, or
/// `None` when it matches none.
///
/// The step is what the Space consumes on a pass, so the same code is
/// accepted once within its step, as RFC 6238 asks.
pub fn matches(seed: &[u8], supplied: &str, unix: u64) -> Option<u64> {
    let supplied = supplied.trim();
    if supplied.len() != DIGITS || !supplied.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let counter = unix / PERIOD_SECS;
    let low = counter.saturating_sub(SKEW_STEPS);
    let high = counter.saturating_add(SKEW_STEPS);
    (low..=high).find(|step| code(seed, step * PERIOD_SECS) == supplied)
}

/// The current Unix time.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// Percent-encodes a label for a URI, leaving the unreserved characters.
fn encode_label(label: &str) -> String {
    let mut encoded = String::with_capacity(label.len());
    for byte in label.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Reports a refused code without the code, the seed, or the challenge.
pub fn log_refusal(operation: &'static str, account: Id) {
    warn!(
        target: "neha::security",
        event = "security.authenticator.refused",
        operation,
        account = %account,
        "an Authenticator code was refused"
    );
}

/// What the integration tests need from inside the crate.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    /// The code an Authenticator shows for a base32 seed now, so a test can
    /// confirm one without an app.
    pub fn code(secret: &str) -> String {
        let seed = super::BASE32
            .decode(secret.as_bytes())
            .expect("a base32 seed");
        super::code(&seed, super::unix_now())
    }

    /// The code the seed shows `steps` from now. A code passes once, so a
    /// test that used one takes the next.
    pub fn code_after(secret: &str, steps: u64) -> String {
        let seed = super::BASE32
            .decode(secret.as_bytes())
            .expect("a base32 seed");
        super::code(&seed, super::unix_now() + steps * super::PERIOD_SECS)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// RFC 6238 Appendix B gives the SHA-1 vectors for this ASCII seed.
    const RFC_SEED: &[u8] = b"12345678901234567890";

    #[test]
    fn the_codes_match_rfc_6238() {
        // The vectors are eight digits; the last six are the code.
        for (unix, expected) in [
            (59_u64, "287082"),
            (1_111_111_109, "081804"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(code(RFC_SEED, unix), expected, "at {unix}");
        }
    }

    #[test]
    fn a_code_is_accepted_within_one_step_either_side() {
        let unix = 1_700_000_000;
        let step = unix / PERIOD_SECS;
        let now = code(RFC_SEED, unix);
        assert_eq!(matches(RFC_SEED, &now, unix), Some(step));
        assert_eq!(matches(RFC_SEED, &format!(" {now} "), unix), Some(step));
        assert_eq!(
            matches(RFC_SEED, &code(RFC_SEED, unix + PERIOD_SECS), unix),
            Some(step + 1)
        );
        assert_eq!(
            matches(RFC_SEED, &code(RFC_SEED, unix - PERIOD_SECS), unix),
            Some(step - 1)
        );
        assert_eq!(
            matches(RFC_SEED, &code(RFC_SEED, unix - 2 * PERIOD_SECS), unix),
            None
        );
        assert_eq!(matches(RFC_SEED, "12345", unix), None);
        assert_eq!(matches(RFC_SEED, "abcdef", unix), None);
    }

    #[test]
    fn the_uri_names_the_space_and_the_user() {
        let secret = base32(RFC_SEED);
        assert_eq!(secret, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(
            otpauth_uri("Ada Lovelace", &secret),
            format!(
                "otpauth://totp/Ada%20Lovelace?secret={secret}&issuer=Neha&algorithm=SHA1&digits=6&period=30"
            )
        );
        assert!(otpauth_uri("Ada", &secret).starts_with("otpauth://totp/Ada?"));
    }

    #[tokio::test]
    async fn a_challenge_settles_once_and_spends_after_five_wrong_codes() {
        let challenges = Challenges::default();
        let account = Principal {
            id: Id::new(),
            display_name: "Ada".to_owned(),
        };
        async fn issue(challenges: &Challenges, account: &Principal) -> String {
            challenges
                .issue(
                    account.clone(),
                    SessionClient::new("cli", "ada"),
                    "hash".to_owned(),
                    vec![1],
                    None,
                )
                .await
        }
        let id = issue(&challenges, &account).await;
        assert!(challenges.peek(&id).await.is_some());
        // A pass settles the challenge once: while it settles, a second
        // caller finds nothing, and a spent step lets it take codes again.
        let seen = AtomicUsize::new(0);
        let settled = challenges
            .complete(&id, || {
                seen.fetch_add(1, Ordering::SeqCst);
                true
            })
            .await;
        assert_eq!(settled.map(|settled| settled.account.id), Some(account.id));
        assert_eq!(challenges.peek(&id).await, None);
        assert_eq!(challenges.complete(&id, || true).await, None);
        challenges.spend(&id).await;
        assert!(
            challenges.peek(&id).await.is_some(),
            "a spent step is one wrong code"
        );
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        let id = issue(&challenges, &account).await;
        for _ in 0..MAX_CODE_TRIES {
            assert_eq!(challenges.complete(&id, || false).await, None);
        }
        assert!(
            challenges.peek(&id).await.is_none(),
            "a spent challenge is gone"
        );
        assert!(challenges.peek("unknown").await.is_none());
    }

    #[tokio::test]
    async fn confirmations_are_bounded_per_account() {
        let challenges = Challenges::default();
        let account = Id::new();
        for _ in 0..MAX_CODE_TRIES {
            assert!(challenges.reserve_confirmation(account).await);
        }
        assert!(!challenges.reserve_confirmation(account).await);
        assert!(challenges.reserve_confirmation(Id::new()).await);
        challenges.clear_confirmation(account).await;
        assert!(challenges.reserve_confirmation(account).await);
    }

    #[tokio::test]
    async fn an_account_holds_at_most_eight_live_challenges() {
        let challenges = Challenges::default();
        let account = Principal {
            id: Id::new(),
            display_name: "Ada".to_owned(),
        };
        let mut ids = Vec::new();
        for _ in 0..(MAX_CHALLENGES_PER_ACCOUNT + 2) {
            ids.push(
                challenges
                    .issue(
                        account.clone(),
                        SessionClient::new("cli", "ada"),
                        "hash".to_owned(),
                        vec![1],
                        None,
                    )
                    .await,
            );
        }
        assert!(
            challenges.peek(&ids[0]).await.is_none(),
            "the oldest gave way"
        );
        assert!(challenges.peek(&ids[1]).await.is_none());
        for id in &ids[2..] {
            assert!(challenges.peek(id).await.is_some());
        }
    }
}
