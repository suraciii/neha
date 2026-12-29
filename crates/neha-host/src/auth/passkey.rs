//! Passkeys: a credential the authenticator holds, and the ceremonies that
//! put one on an account and sign a User in with it.
//!
//! The Control Plane or a Space never receives a private key. It stores the
//! public key beside the account and asks the authenticator to sign a
//! challenge, so a record cannot sign anything by itself.
//!
//! A ceremony is a challenge held in memory for five minutes and bound to one
//! account and one purpose. A ceremony settles once: two responses carrying
//! one challenge earn one result, and the second finds nothing.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::{
    CreationChallengeResponse, DiscoverableAuthentication, DiscoverableKey, Passkey,
    PasskeyAuthentication, PasskeyRegistration, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, Url, Webauthn, WebauthnBuilder,
};

use neha::auth_state::AuthStateBackend;
use neha::seam::SessionClient;
use neha_net::auth_state::{self, unix_micros_now};

/// The origin a browser performs a ceremony on: the Space's public HTTPS
/// origin, scheme, host, and port.
pub type Origin = Url;

/// How long a ceremony may be answered.
pub const CEREMONY_TTL: Duration = Duration::from_secs(5 * 60);

/// How long an anonymous discoverable sign-in ceremony may be answered.
pub const DISCOVERABLE_CEREMONY_TTL: Duration = Duration::from_secs(2 * 60);

/// How many ceremonies the Space holds at once. Past this a start is
/// refused rather than answered, so a flood costs a retry, not memory.
const MAX_CEREMONIES: usize = 256;

/// How many anonymous discoverable sign-in ceremonies may wait at once.
/// Kept in its own bucket so unauthenticated traffic never starves signed-in
/// registrations or identifier-addressed passkey sign-ins.
const MAX_DISCOVERABLE_CEREMONIES: usize = 256;

/// How many ceremonies one account holds at once. Reaching it drops that
/// account's own earliest expiry; another account's work is never touched.
pub const MAX_CEREMONIES_PER_ACCOUNT: usize = 8;

/// Why a ceremony was refused.
#[derive(Debug, thiserror::Error)]
pub enum PasskeyError {
    /// The Space answers on no HTTPS origin, so no browser offers a ceremony.
    #[error("this Space offers no passkey")]
    Unavailable,
    /// The ceremony identifier names nothing, or its five minutes passed.
    #[error("the passkey challenge is no longer usable")]
    Expired,
    /// The ceremony belongs to another account or another purpose.
    #[error("the passkey challenge is not this one")]
    Mismatch,
    /// The Space could not read the browser's answer.
    #[error("the browser's answer is not a passkey")]
    Malformed,
    /// The authenticator's answer did not verify.
    #[error("the passkey did not verify")]
    Refused,
    /// The record refused the credential.
    #[error("the Space could not keep the passkey")]
    Record(String),
    /// The Space holds as many ceremonies as it may.
    #[error("too many passkey ceremonies are running")]
    Busy,
}

/// Whether a browser performs a WebAuthn ceremony on one origin.
///
/// An HTTPS origin is secure, and so is `localhost` and any `*.localhost`
/// address: browsers resolve those to the loopback interface and treat them
/// as secure, which is how a Local Space on one machine offers a passkey.
pub fn ceremony_origin(origin: &Url) -> bool {
    if origin.domain().is_none() {
        return false;
    }
    match origin.scheme() {
        "https" => true,
        "http" => origin.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".localhost")
        }),
        _ => false,
    }
}

/// Whether an assertion's counter may settle the credential it verified.
///
/// A credential that has only ever reported zero keeps reporting zero (a
/// synced passkey), and is accepted. Any other credential must move past the
/// counter the record already holds; an equal or lower one is a replay or a
/// clone.
pub fn counter_moved(stored: u64, seen: u64) -> bool {
    stored == 0 && seen == 0 || seen > stored
}

use crate::store::HostError;

/// How many passkeys one Account may hold.
pub const MAX_PASSKEYS: usize = 10;

/// The longest passkey name, in Unicode scalar values.
pub const MAX_PASSKEY_NAME_CHARS: usize = 64;

/// A passkey name cannot be shown unambiguously.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidPasskeyName;

/// Trims an optional passkey name and rejects text a credential list cannot show.
pub fn normalize_passkey_name(name: Option<&str>) -> Result<Option<String>, InvalidPasskeyName> {
    let Some(name) = name else {
        return Ok(None);
    };
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_PASSKEY_NAME_CHARS
        || trimmed.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '\u{061C}'
                        | '\u{200E}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
    {
        return Err(InvalidPasskeyName);
    }
    Ok(Some(trimmed.to_owned()))
}

/// Applies one verified assertion to the stored credential, answering the
/// state to keep, or `None` when the record already holds it.
pub fn settle_passkey(
    stored: &str,
    result: &webauthn_rs::prelude::AuthenticationResult,
) -> Result<Option<String>, HostError> {
    let mut passkey: webauthn_rs::prelude::Passkey = serde_json::from_str(stored)
        .map_err(|_| HostError::Invalid("a stored passkey cannot be read".to_owned()))?;
    let seen = u64::from(result.counter());
    let stored_counter = serde_json::from_str::<serde_json::Value>(stored)
        .ok()
        .and_then(|state| state["cred"]["counter"].as_u64())
        .ok_or_else(|| HostError::Invalid("a stored passkey cannot be read".to_owned()))?;
    let changed = passkey.update_credential(result);
    if !counter_moved(stored_counter, seen) {
        return Err(HostError::PasskeyReplayed);
    }
    match changed {
        None => Err(HostError::PasskeyMissing),
        Some(false) => Ok(None),
        Some(true) => serde_json::to_string(&passkey)
            .map(Some)
            .map_err(|_| HostError::Invalid("a stored passkey cannot be read".to_owned())),
    }
}

/// What one pending ceremony will do when it is answered.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Purpose {
    /// Add a credential to the signed-in account.
    Register,
    /// Sign the account in.
    SignIn,
}

/// The Account facts a ceremony needs, independent of its storage authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    /// The Account the ceremony belongs to.
    pub id: Id,
    /// The name the authenticator shows for the Account.
    pub display_name: String,
}

/// The state one ceremony answers with.
#[derive(Clone, Serialize, Deserialize)]
enum Step {
    Register(Box<PasskeyRegistration>),
    SignIn(Box<PasskeyAuthentication>),
}

#[derive(Serialize, Deserialize)]
struct Ceremony {
    purpose: Purpose,
    account: Principal,
    client: SessionClient,
    step: Step,
    expires_at: i64,
}

#[derive(Serialize, Deserialize)]
struct DiscoverableCeremony {
    client: SessionClient,
    step: Box<DiscoverableAuthentication>,
    expires_at: i64,
}

/// The live ceremonies, and the browser-facing ceremonies they belong to.
pub struct Passkeys {
    webauthn: Webauthn,
    state: Arc<dyn AuthStateBackend>,
    scope: String,
}

pub use neha_host_api::PasskeyView;

impl Passkeys {
    /// Builds the ceremonies for one Space's browser origin.
    ///
    /// A browser performs a ceremony only on an origin it treats as secure,
    /// and WebAuthn binds the credential to that origin's host: the Space's
    /// public HTTPS origin, or the loopback `.localhost` one a Local Space
    /// serves, which browsers accept as secure too.
    pub fn new(origin: &Url) -> Result<Self, PasskeyError> {
        Self::with_backend(origin, auth_state::local(), "space")
    }

    /// Builds ceremonies over one authentication state backend.
    pub fn with_backend(
        origin: &Url,
        state: Arc<dyn AuthStateBackend>,
        scope: impl Into<String>,
    ) -> Result<Self, PasskeyError> {
        if !ceremony_origin(origin) {
            return Err(PasskeyError::Unavailable);
        }
        let Some(host) = origin.domain() else {
            return Err(PasskeyError::Unavailable);
        };
        let webauthn = WebauthnBuilder::new(host, origin)
            .and_then(|builder| builder.build())
            .map_err(|error| PasskeyError::Record(error.to_string()))?;

        Ok(Self {
            webauthn,
            state,
            scope: scope.into(),
        })
    }

    /// Starts adding a credential to the signed-in account.
    pub async fn start_registration(
        &self,
        account: &Principal,
        client: &SessionClient,
        existing: &[Vec<u8>],
    ) -> Result<(String, CreationChallengeResponse), PasskeyError> {
        // A credential the account already holds is not offered again: the
        // browser is asked to skip it, so a second registration of the same
        // authenticator makes a new key rather than a duplicate.
        let exclude = (!existing.is_empty()).then(|| existing.to_vec());
        let (mut options, state) = self
            .webauthn
            .start_passkey_registration(
                *account.id.as_uuid(),
                &account.display_name,
                &account.display_name,
                exclude,
            )
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        // Prefer discoverable credentials so modern authenticators (iCloud
        // Keychain, Windows Hello, password managers) support 1-tap
        // usernameless sign-in while non-resident keys still register cleanly.
        if let Some(selection) = options.public_key.authenticator_selection.as_mut()
            && let Ok(preferred) = serde_json::from_str("\"preferred\"")
        {
            selection.resident_key = Some(preferred);
        }
        let challenge = self
            .hold(
                Purpose::Register,
                account,
                client,
                Step::Register(Box::new(state)),
            )
            .await?;

        Ok((challenge, options))
    }

    /// Answers a registration with the credential the authenticator made.
    pub async fn finish_registration(
        &self,
        challenge: &str,
        account: Id,
        client: &SessionClient,
        credential: &RegisterPublicKeyCredential,
    ) -> Result<Passkey, PasskeyError> {
        let Some(Step::Register(state)) = self
            .take(challenge, Purpose::Register, account, client)
            .await
        else {
            return Err(PasskeyError::Mismatch);
        };
        let passkey = self
            .webauthn
            .finish_passkey_registration(credential, &state)
            .map_err(|_| PasskeyError::Refused)?;

        Ok(passkey)
    }

    /// Starts signing an account in with one of its credentials.
    pub async fn start_authentication(
        &self,
        account: &Principal,
        passkeys: &[Passkey],
        client: &SessionClient,
    ) -> Result<(String, RequestChallengeResponse), PasskeyError> {
        if passkeys.is_empty() {
            return Err(PasskeyError::Mismatch);
        }
        let (options, state) = self
            .webauthn
            .start_passkey_authentication(passkeys)
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        let challenge = self
            .hold(
                Purpose::SignIn,
                account,
                client,
                Step::SignIn(Box::new(state)),
            )
            .await?;

        Ok((challenge, options))
    }

    /// Answers a sign-in with the assertion the authenticator made.
    ///
    /// The returned credential names which of the account's passkeys signed,
    /// so the record can keep its counter up to date.
    pub async fn finish_authentication(
        &self,
        challenge: &str,
        account: Id,
        client: &SessionClient,
        credential: &PublicKeyCredential,
    ) -> Result<webauthn_rs::prelude::AuthenticationResult, PasskeyError> {
        let Some(Step::SignIn(state)) =
            self.take(challenge, Purpose::SignIn, account, client).await
        else {
            return Err(PasskeyError::Mismatch);
        };
        let result = self
            .webauthn
            .finish_passkey_authentication(credential, &state)
            .map_err(|_| PasskeyError::Refused)?;

        Ok(result)
    }

    /// Starts a usernameless (discoverable) passkey sign-in ceremony in an
    /// isolated transient bucket with a short TTL.
    pub async fn start_discoverable_authentication(
        &self,
        client: &SessionClient,
    ) -> Result<(String, RequestChallengeResponse), PasskeyError> {
        let (mut options, state) = self
            .webauthn
            .start_discoverable_authentication()
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        // Clear `conditional` mediation so `navigator.credentials.get` opens
        // the modal passkey chooser immediately on button click.
        options.mediation = None;
        let challenge = self.hold_discoverable(client, state).await?;
        Ok((challenge, options))
    }

    /// Extracts `(account_id, credential_id)` from a discoverable assertion.
    pub fn identify_discoverable_authentication<'a>(
        &self,
        credential: &'a PublicKeyCredential,
    ) -> Result<(Id, &'a [u8]), PasskeyError> {
        let (uuid, cred_id) = self
            .webauthn
            .identify_discoverable_authentication(credential)
            .map_err(|_| PasskeyError::Refused)?;
        let id = Id::from_uuid(uuid).ok_or(PasskeyError::Refused)?;
        Ok((id, cred_id))
    }

    /// Atomically consumes a live, client-bound discoverable ceremony so a
    /// challenge can never be replayed across failed verification attempts.
    pub async fn take_discoverable_authentication(
        &self,
        challenge: &str,
        client: &SessionClient,
    ) -> Option<Box<DiscoverableAuthentication>> {
        let bytes = self
            .state
            .consume(&self.discoverable_kind(), challenge)
            .await
            .ok()?;
        let held: DiscoverableCeremony = serde_json::from_slice(&bytes?).ok()?;
        if held.expires_at <= unix_micros_now() {
            return None;
        }
        if held.client.kind != client.kind || held.client.name != client.name {
            return None;
        }
        Some(held.step)
    }

    /// Verifies `credential` against an already-consumed discoverable ceremony
    /// and the stored [`Passkey`] identified for that Account.
    pub fn verify_discoverable_authentication(
        &self,
        state: DiscoverableAuthentication,
        credential: &PublicKeyCredential,
        stored: Passkey,
    ) -> Result<webauthn_rs::prelude::AuthenticationResult, PasskeyError> {
        let cred = DiscoverableKey::from(stored);
        self.webauthn
            .finish_discoverable_authentication_v2(credential, state, &cred)
            .map_err(|_| PasskeyError::Refused)
    }

    /// Returns the account one live ceremony belongs to, without spending
    /// it: the finishing step charges its budget before it verifies.
    pub async fn peek(&self, challenge: &str) -> Option<Principal> {
        let bytes = self.state.get(&self.kind(), challenge).await.ok()?;
        let held: Ceremony = serde_json::from_slice(&bytes?).ok()?;
        (held.expires_at > unix_micros_now()).then_some(held.account)
    }

    /// Holds one ceremony and returns what the browser names it by.
    async fn hold(
        &self,
        purpose: Purpose,
        account: &Principal,
        client: &SessionClient,
        step: Step,
    ) -> Result<String, PasskeyError> {
        let mut bytes = [0_u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        let id = URL_SAFE_NO_PAD.encode(bytes);
        let ceremony = Ceremony {
            purpose,
            account: account.clone(),
            client: client.clone(),
            step,
            expires_at: unix_micros_now()
                + i64::try_from(CEREMONY_TTL.as_micros()).unwrap_or(i64::MAX),
        };
        let kind = self.kind();
        let held = self
            .state
            .entries(&kind)
            .await
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        // The table holds only live work. A start past the global bound is
        // refused instead of evicting someone else's ceremony. This admission
        // check is approximate across replicas: entries and put are separate
        // AuthState operations, so concurrent starts can both pass the bound.
        if held.len() >= MAX_CEREMONIES {
            return Err(PasskeyError::Busy);
        }
        // One account's own registration gives way to its next, because the
        // caller is signed in and a retry is that User's own choice. A
        // sign-in start is anonymous, so at capacity it is refused instead:
        // it never displaces a challenge the named User already holds.
        let mut own = held
            .into_iter()
            .filter(|(_, stored)| {
                serde_json::from_slice::<Ceremony>(&stored.value)
                    .is_ok_and(|held| held.purpose == purpose && held.account.id == account.id)
            })
            .collect::<Vec<_>>();
        let held_by_account = own.len();
        if held_by_account >= MAX_CEREMONIES_PER_ACCOUNT {
            if purpose == Purpose::SignIn {
                return Err(PasskeyError::Busy);
            }
            own.sort_by_key(|(_, stored)| stored.expires_at);
            if let Some((oldest, _)) = own.first() {
                self.state
                    .remove(&kind, oldest)
                    .await
                    .map_err(|error| PasskeyError::Record(error.to_string()))?;
            }
        }
        let bytes = serde_json::to_vec(&ceremony)
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        self.state
            .put(&kind, &id, bytes, ceremony.expires_at)
            .await
            .map_err(|error| PasskeyError::Record(error.to_string()))?;

        Ok(id)
    }

    /// Settles one ceremony, once: the state leaves the table as it is read,
    /// so a second answer finds nothing.
    async fn take(
        &self,
        challenge: &str,
        purpose: Purpose,
        account: Id,
        client: &SessionClient,
    ) -> Option<Step> {
        let bytes = self.state.consume(&self.kind(), challenge).await.ok()?;
        let held: Ceremony = serde_json::from_slice(&bytes?).ok()?;
        if held.expires_at <= unix_micros_now() {
            return None;
        }
        if held.purpose != purpose
            || held.account.id != account
            || held.client.kind != client.kind
            || held.client.name != client.name
        {
            return None;
        }

        Some(held.step)
    }

    async fn hold_discoverable(
        &self,
        client: &SessionClient,
        step: DiscoverableAuthentication,
    ) -> Result<String, PasskeyError> {
        let mut bytes = [0_u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        let id = URL_SAFE_NO_PAD.encode(bytes);
        let ceremony = DiscoverableCeremony {
            client: client.clone(),
            step: Box::new(step),
            expires_at: unix_micros_now()
                + i64::try_from(DISCOVERABLE_CEREMONY_TTL.as_micros()).unwrap_or(i64::MAX),
        };
        let kind = self.discoverable_kind();
        let held = self
            .state
            .entries(&kind)
            .await
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        if held.len() >= MAX_DISCOVERABLE_CEREMONIES {
            return Err(PasskeyError::Busy);
        }
        let encoded = serde_json::to_vec(&ceremony)
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        self.state
            .put(&kind, &id, encoded, ceremony.expires_at)
            .await
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        Ok(id)
    }

    fn kind(&self) -> String {
        format!("passkey:{}", self.scope)
    }

    fn discoverable_kind(&self) -> String {
        format!("passkey-discoverable:{}", self.scope)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_CEREMONIES_PER_ACCOUNT, Principal, ceremony_origin};
    use neha::id::Id;
    use neha::seam::SessionClient;
    use webauthn_rs::prelude::Url;

    fn origin(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn a_ceremony_runs_only_on_an_origin_a_browser_trusts() {
        assert!(ceremony_origin(&origin("https://chat.example.org")));
        assert!(ceremony_origin(&origin("https://chat.example.org:8443")));
        assert!(ceremony_origin(&origin("http://localhost:7351")));
        assert!(ceremony_origin(&origin("http://neha-abc.localhost:7351")));
        assert!(!ceremony_origin(&origin("https://127.0.0.1:7351")));
        assert!(!ceremony_origin(&origin("https://[::1]:7351")));
        assert!(!ceremony_origin(&origin("http://127.0.0.1:7351")));
        assert!(!ceremony_origin(&origin("http://space.example.org")));
    }

    #[tokio::test]
    async fn a_full_account_drops_its_own_oldest_ceremony_only() {
        let ceremonies =
            super::Passkeys::new(&Url::parse("http://neha-abc.localhost:7351").unwrap()).unwrap();
        let client = SessionClient::new("browser", "Chrome");
        let account = Principal {
            id: Id::new(),
            display_name: "Ada".to_owned(),
        };
        let other = Principal {
            id: Id::new(),
            display_name: "Grace".to_owned(),
        };
        let (other_challenge, _) = ceremonies
            .start_registration(&other, &client, &[])
            .await
            .unwrap();
        let mut held = Vec::new();
        for _ in 0..MAX_CEREMONIES_PER_ACCOUNT {
            held.push(
                ceremonies
                    .start_registration(&account, &client, &[])
                    .await
                    .unwrap()
                    .0,
            );
        }
        // The account's own oldest gives way to its next ceremony, and the
        // other account's work is untouched.
        let (fresh, _) = ceremonies
            .start_registration(&account, &client, &[])
            .await
            .unwrap();
        assert!(ceremonies.peek(&held[0]).await.is_none());
        assert!(ceremonies.peek(&held[1]).await.is_some());
        assert!(ceremonies.peek(&fresh).await.is_some());
        assert!(ceremonies.peek(&other_challenge).await.is_some());
    }

    #[test]
    fn only_a_counter_that_can_settle_the_record_is_accepted() {
        // A synced passkey reports zero for its whole life.
        assert!(super::counter_moved(0, 0));
        // The first assertion that moves a counter is a jump from zero.
        assert!(super::counter_moved(0, 1));
        assert!(super::counter_moved(4, 5));
        // An equal or lower counter is a replay or a clone.
        assert!(!super::counter_moved(4, 4));
        assert!(!super::counter_moved(4, 3));
        assert!(!super::counter_moved(4, 0));
    }

    fn registered() -> webauthn_rs::prelude::Passkey {
        use webauthn_authenticator_rs::AuthenticatorBackend;
        use webauthn_authenticator_rs::softpasskey::SoftPasskey;
        use webauthn_rs::prelude::{Uuid, WebauthnBuilder};

        let origin = Url::parse("https://chat.example.org").unwrap();
        let webauthn = WebauthnBuilder::new("chat.example.org", &origin)
            .unwrap()
            .build()
            .unwrap();
        let (options, state) = webauthn
            .start_passkey_registration(Uuid::new_v4(), "Ada", "Ada", None)
            .unwrap();
        let mut authenticator = SoftPasskey::new(true);
        let credential = authenticator
            .perform_register(origin, options.public_key, 60_000)
            .unwrap();

        webauthn
            .finish_passkey_registration(&credential, &state)
            .unwrap()
    }

    fn assertion(
        passkey: &webauthn_rs::prelude::Passkey,
        counter: u32,
        backup_state: bool,
    ) -> webauthn_rs::prelude::AuthenticationResult {
        use base64::Engine as _;

        serde_json::from_value(serde_json::json!({
            "cred_id": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(passkey.cred_id()),
            "needs_update": true,
            "user_verified": true,
            "backup_state": backup_state,
            "backup_eligible": backup_state,
            "counter": counter,
            "extensions": {},
        }))
        .unwrap()
    }

    #[test]
    fn a_zero_counter_sign_in_keeps_the_backup_state_it_reports() {
        let passkey = registered();
        let stored = serde_json::to_string(&passkey).unwrap();

        let settled = super::settle_passkey(&stored, &assertion(&passkey, 0, true))
            .unwrap()
            .expect("a backup-state change is stored");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&settled).unwrap()["cred"]["backup_state"],
            true
        );

        assert!(
            super::settle_passkey(&stored, &assertion(&passkey, 0, false))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_counter_that_moved_is_kept_and_a_replay_is_refused() {
        use crate::store::HostError;

        let passkey = registered();
        let stored = serde_json::to_string(&passkey).unwrap();
        let advanced = super::settle_passkey(&stored, &assertion(&passkey, 3, false))
            .unwrap()
            .expect("a counter that moved is stored");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&advanced).unwrap()["cred"]["counter"],
            3
        );
        assert!(matches!(
            super::settle_passkey(&advanced, &assertion(&passkey, 3, false)),
            Err(HostError::PasskeyReplayed)
        ));
        let other = registered();
        assert!(matches!(
            super::settle_passkey(&stored, &assertion(&other, 4, false)),
            Err(HostError::PasskeyMissing)
        ));
    }

    #[tokio::test]
    async fn discoverable_passkey_round_trips_and_stays_isolated_from_regular_bucket() {
        use base64::Engine as _;
        use webauthn_authenticator_rs::AuthenticatorBackend;
        use webauthn_authenticator_rs::softpasskey::SoftPasskey;

        let origin = Url::parse("https://chat.example.org").unwrap();
        let ceremonies = super::Passkeys::new(&origin).unwrap();
        let client = SessionClient::new("browser", "");
        let account = Principal {
            id: Id::new(),
            display_name: "Ada".to_owned(),
        };
        let (reg_challenge, reg_options) = ceremonies
            .start_registration(&account, &client, &[])
            .await
            .unwrap();
        let reg_json = serde_json::to_value(&reg_options).unwrap();
        assert_eq!(
            reg_json["publicKey"]["authenticatorSelection"]["residentKey"],
            serde_json::json!("preferred"),
            "registrations must prefer discoverable credentials"
        );
        let mut authenticator = SoftPasskey::new(true);
        let reg_cred = authenticator
            .perform_register(origin.clone(), reg_options.public_key, 60_000)
            .unwrap();
        let passkey = ceremonies
            .finish_registration(&reg_challenge, account.id, &client, &reg_cred)
            .await
            .unwrap();

        let (auth_challenge, auth_options) = ceremonies
            .start_discoverable_authentication(&client)
            .await
            .unwrap();
        assert!(
            auth_options.mediation.is_none(),
            "button-triggered discoverable login must not stall in conditional mediation"
        );
        assert!(
            auth_options.public_key.allow_credentials.is_empty(),
            "discoverable sign-in must send empty allowCredentials"
        );
        // `SoftPasskey` signs only against explicit `allow_credentials` and omits
        // `user_handle`; emulate a discoverable authenticator signing the exact
        // server challenge and returning `user_handle = account.id`.
        let mut soft_request = auth_options.public_key.clone();
        soft_request.allow_credentials = serde_json::from_value(serde_json::json!([{
            "type": "public-key",
            "id": super::URL_SAFE_NO_PAD.encode(passkey.cred_id()),
        }]))
        .unwrap();
        let mut assertion = authenticator
            .perform_auth(origin, soft_request, 60_000)
            .unwrap();
        assertion.response.user_handle = Some(account.id.as_uuid().as_bytes().to_vec());
        let state = ceremonies
            .take_discoverable_authentication(&auth_challenge, &client)
            .await
            .expect("live discoverable ceremony");
        assert!(
            ceremonies
                .take_discoverable_authentication(&auth_challenge, &client)
                .await
                .is_none(),
            "discoverable ceremony must be single-use"
        );
        let (identified_id, cred_id) = ceremonies
            .identify_discoverable_authentication(&assertion)
            .unwrap();
        assert_eq!(identified_id, account.id);
        assert_eq!(cred_id, passkey.cred_id().as_slice());
        let verified = ceremonies
            .verify_discoverable_authentication(*state, &assertion, passkey)
            .unwrap();
        assert_eq!(verified.cred_id(), cred_id);

        // Saturating anonymous discoverable ceremonies must never block
        // authenticated registration ceremonies in the primary bucket.
        for _ in 0..super::MAX_DISCOVERABLE_CEREMONIES {
            ceremonies
                .start_discoverable_authentication(&client)
                .await
                .unwrap();
        }
        assert!(matches!(
            ceremonies.start_discoverable_authentication(&client).await,
            Err(super::PasskeyError::Busy)
        ));
        assert!(
            ceremonies
                .start_registration(&account, &client, &[])
                .await
                .is_ok()
        );
    }
}
