//! Passkeys: a credential the authenticator holds, and the ceremonies that
//! put one on an account and sign a User in with it.
//!
//! The Space never receives a private key. It stores the public key beside the
//! account and asks the authenticator to sign a challenge, so a record cannot
//! sign anything by itself.
//!
//! A ceremony is a challenge held in memory for five minutes and bound to one
//! account and one purpose. A ceremony settles once: two responses carrying
//! one challenge earn one result, and the second finds nothing.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use rand::Rng as _;
use serde::Serialize;
use webauthn_rs::prelude::{
    CreationChallengeResponse, Passkey, PasskeyAuthentication, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, RequestChallengeResponse, Url, Webauthn,
    WebauthnBuilder,
};

use crate::identity::{Account, SessionClient};

/// The origin a browser performs a ceremony on: the Space's public HTTPS
/// origin, scheme, host, and port.
pub type Origin = Url;

/// How long a ceremony may be answered.
pub const CEREMONY_TTL: Duration = Duration::from_secs(5 * 60);

/// How many ceremonies the Space holds at once. Past this a start is
/// refused rather than answered, so a flood costs a retry, not memory.
const MAX_CEREMONIES: usize = 256;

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
    match origin.scheme() {
        "https" => true,
        "http" => origin.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".localhost")
        }),
        _ => false,
    }
}

/// What one pending ceremony will do when it is answered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// Add a credential to the signed-in account.
    Register,
    /// Sign the account in.
    SignIn,
}

/// The state one ceremony answers with.
enum Step {
    Register(Box<PasskeyRegistration>),
    SignIn(Box<PasskeyAuthentication>),
}

struct Ceremony {
    purpose: Purpose,
    account: Account,
    client: SessionClient,
    step: Step,
    expires: Instant,
}

/// The live ceremonies, and the browser-facing ceremonies they belong to.
pub struct Passkeys {
    webauthn: Webauthn,
    ceremonies: Mutex<HashMap<String, Ceremony>>,
}

/// One passkey as the client lists it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyView {
    /// The credential's identifier, as the browser spells it.
    pub id: String,
    /// When the account added it.
    pub created_at: i64,
    /// The name the User gave it, or none for an unnamed credential.
    pub name: Option<String>,
    /// Whether this credential signed the current session in.
    pub current_session: bool,
    /// How many live sessions this credential signed in, including the current
    /// one when it belongs to this credential.
    pub session_count: u32,
}

impl Passkeys {
    /// Builds the ceremonies for one Space's browser origin.
    ///
    /// A browser performs a ceremony only on an origin it treats as secure,
    /// and WebAuthn binds the credential to that origin's host: the Space's
    /// public HTTPS origin, or the loopback `.localhost` one a Local Space
    /// serves, which browsers accept as secure too.
    pub fn new(origin: &Url) -> Result<Self, PasskeyError> {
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
            ceremonies: Mutex::new(HashMap::new()),
        })
    }

    /// Starts adding a credential to the signed-in account.
    pub fn start_registration(
        &self,
        account: &Account,
        client: &SessionClient,
        existing: &[Vec<u8>],
    ) -> Result<(String, CreationChallengeResponse), PasskeyError> {
        // A credential the account already holds is not offered again: the
        // browser is asked to skip it, so a second registration of the same
        // authenticator makes a new key rather than a duplicate.
        let exclude = (!existing.is_empty()).then(|| existing.to_vec());
        let (options, state) = self
            .webauthn
            .start_passkey_registration(
                *account.id.as_uuid(),
                &account.display_name,
                &account.display_name,
                exclude,
            )
            .map_err(|error| PasskeyError::Record(error.to_string()))?;
        let challenge = self.hold(
            Purpose::Register,
            account,
            client,
            Step::Register(Box::new(state)),
        )?;

        Ok((challenge, options))
    }

    /// Answers a registration with the credential the authenticator made.
    pub fn finish_registration(
        &self,
        challenge: &str,
        account: Id,
        client: &SessionClient,
        credential: &RegisterPublicKeyCredential,
    ) -> Result<Passkey, PasskeyError> {
        let Some(Step::Register(state)) = self.take(challenge, Purpose::Register, account, client)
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
    pub fn start_authentication(
        &self,
        account: &Account,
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
        let challenge = self.hold(
            Purpose::SignIn,
            account,
            client,
            Step::SignIn(Box::new(state)),
        )?;

        Ok((challenge, options))
    }

    /// Answers a sign-in with the assertion the authenticator made.
    ///
    /// The returned credential names which of the account's passkeys signed,
    /// so the record can keep its counter up to date.
    pub fn finish_authentication(
        &self,
        challenge: &str,
        account: Id,
        client: &SessionClient,
        credential: &PublicKeyCredential,
    ) -> Result<webauthn_rs::prelude::AuthenticationResult, PasskeyError> {
        let Some(Step::SignIn(state)) = self.take(challenge, Purpose::SignIn, account, client)
        else {
            return Err(PasskeyError::Mismatch);
        };
        let result = self
            .webauthn
            .finish_passkey_authentication(credential, &state)
            .map_err(|_| PasskeyError::Refused)?;

        Ok(result)
    }

    /// Returns the account one live ceremony belongs to, without spending
    /// it: the finishing step charges its budget before it verifies.
    pub fn peek(&self, challenge: &str) -> Option<Account> {
        let ceremonies = self
            .ceremonies
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let held = ceremonies.get(challenge)?;
        if held.expires <= Instant::now() {
            return None;
        }

        Some(held.account.clone())
    }

    /// Holds one ceremony and returns what the browser names it by.
    fn hold(
        &self,
        purpose: Purpose,
        account: &Account,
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
            expires: Instant::now() + CEREMONY_TTL,
        };
        let mut ceremonies = self
            .ceremonies
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        ceremonies.retain(|_, held| held.expires > now);
        // The table holds only live work. A start past the global bound is
        // refused instead of evicting someone else's ceremony.
        if ceremonies.len() >= MAX_CEREMONIES {
            return Err(PasskeyError::Busy);
        }
        // One account's own registration gives way to its next, because the
        // caller is signed in and a retry is that User's own choice. A
        // sign-in start is anonymous, so at capacity it is refused instead:
        // it never displaces a challenge the named User already holds.
        let held_by_account = ceremonies
            .iter()
            .filter(|(_, held)| held.purpose == purpose && held.account.id == account.id)
            .count();
        if held_by_account >= MAX_CEREMONIES_PER_ACCOUNT {
            if purpose == Purpose::SignIn {
                return Err(PasskeyError::Busy);
            }
            if let Some(own) = ceremonies
                .iter()
                .filter(|(_, held)| held.purpose == purpose && held.account.id == account.id)
                .min_by_key(|(_, held)| held.expires)
                .map(|(id, _)| id.clone())
            {
                ceremonies.remove(&own);
            }
        }
        ceremonies.insert(id.clone(), ceremony);

        Ok(id)
    }

    /// Settles one ceremony, once: the state leaves the table as it is read,
    /// so a second answer finds nothing.
    fn take(
        &self,
        challenge: &str,
        purpose: Purpose,
        account: Id,
        client: &SessionClient,
    ) -> Option<Step> {
        let mut ceremonies = self
            .ceremonies
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let held = ceremonies.remove(challenge)?;
        if held.expires <= Instant::now() {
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
}

#[cfg(test)]
mod tests {
    use super::{MAX_CEREMONIES_PER_ACCOUNT, ceremony_origin};
    use crate::identity::{Account, SessionClient};
    use neha::id::Id;
    use webauthn_rs::prelude::Url;

    fn origin(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn a_ceremony_runs_only_on_an_origin_a_browser_trusts() {
        assert!(ceremony_origin(&origin("https://chat.example.org")));
        assert!(ceremony_origin(&origin("https://chat.example.org:8443")));
        assert!(ceremony_origin(&origin("http://neha-abc.localhost:7351")));
        assert!(!ceremony_origin(&origin("http://127.0.0.1:7351")));
        assert!(!ceremony_origin(&origin("http://space.example.org")));
    }

    #[test]
    fn a_full_account_drops_its_own_oldest_ceremony_only() {
        let ceremonies =
            super::Passkeys::new(&Url::parse("http://neha-abc.localhost:7351").unwrap()).unwrap();
        let client = SessionClient::new("browser", "Chrome");
        let account = Account {
            id: Id::new(),
            display_name: "Ada".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let other = Account {
            id: Id::new(),
            display_name: "Grace".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let (other_challenge, _) = ceremonies.start_registration(&other, &client, &[]).unwrap();
        let mut held = Vec::new();
        for _ in 0..MAX_CEREMONIES_PER_ACCOUNT {
            held.push(
                ceremonies
                    .start_registration(&account, &client, &[])
                    .unwrap()
                    .0,
            );
        }
        // The account's own oldest gives way to its next ceremony, and the
        // other account's work is untouched.
        let (fresh, _) = ceremonies
            .start_registration(&account, &client, &[])
            .unwrap();
        assert!(ceremonies.peek(&held[0]).is_none());
        assert!(ceremonies.peek(&held[1]).is_some());
        assert!(ceremonies.peek(&fresh).is_some());
        assert!(ceremonies.peek(&other_challenge).is_some());
    }
}
