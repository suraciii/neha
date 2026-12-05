//! Accounts, passwords, paired Computers, and device tokens.
//!
//! The Identity seam owns Accounts, Sessions, invitations, Authenticators,
//! Passkeys, pairing, and delegated Memberships. SQLite is the default
//! implementation; callers depend only on this module's types and traits.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::role::Role;
use neha::time::Timestamp;
use rand::{Rng as _, RngExt as _};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::home::Home;
use crate::passkey::PasskeyView;
use crate::schema;

#[cfg(feature = "postgres")]
pub(crate) mod postgres;
pub(crate) mod sqlite;
pub(crate) mod ticket;

pub use sqlite::account::{
    Account, AuthenticatorChange, AuthenticatorStarted, Login, MAX_DISPLAY_NAME_CHARS,
    MAX_PASSKEY_NAME_CHARS, MAX_PASSKEYS, MIN_PASSWORD_BYTES, normalize_passkey_name,
};
pub(crate) use sqlite::account::{hash_password, password_matches};
pub use sqlite::device_login::{DeviceLoginPreview, DeviceLoginStart, DeviceLoginState};
pub use sqlite::invitations::{
    INVITATION_TTL_SECS, Invitation, InvitationCreated, InvitationRevoked,
    MAX_INVITATION_LABEL_CHARS,
};
pub use sqlite::pairing::{
    MAX_CODE_TRIES, MAX_PENDING_PAIRINGS, MAX_PENDING_PER_SOURCE, PAIRING_POLL_SECS,
    PAIRING_TTL_SECS, PairingAttempts, PairingClaim, PairingRequest, PairingStart, PairingState,
};
pub use sqlite::sessions::{
    Authenticated, SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS, Session, SessionClient,
};

/// One claimed local ticket and the User it admits.
pub type LocalTicketClaim = (Id, [u8; 32]);

/// The passkey state transition a sign-in performs inside its transaction.
pub type PasskeyUpdate<'a> =
    Box<dyn FnOnce(&str) -> Result<Option<String>, IdentityError> + Send + 'a>;

/// One stored passkey credential and its creation time.
pub type StoredPasskey = (Vec<u8>, String, i64);

/// One sealed Authenticator seed and whether the User confirmed it.
pub type AuthenticatorSeed = (Vec<u8>, bool);

/// The command, Event command, and author of one pending invitation notice.
pub type InvitationNotice = (Id, Id, Id);

/// The most unused local tickets one owner may hold at once.
///
/// Issuing past the cap drops the oldest, so a caller that keeps asking for
/// tickets cannot make the table grow without bound.
pub const MAX_LOCAL_TICKETS_PER_OWNER: i64 = 8;

/// The bytes of random device identifier a pairing starts with.
const DEVICE_BYTES: usize = 16;

/// The characters of a pairing code.
const CODE_CHARS: usize = 8;

/// Base32 without the characters that look alike: `I` and `O`, `0` and `1`.
///
/// Eight characters from the 32 remaining ones carry 40 bits.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub trait IdentityBackend: Send + Sync {
    fn clear_local_tickets(&self) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn remember_local_ticket<'a>(
        &'a self,
        ticket: &'a str,
        owner: Id,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<[u8; 32], IdentityError>>;
    fn claim_local_ticket<'a>(
        &'a self,
        ticket: &'a str,
    ) -> BoxFuture<'a, Result<Option<LocalTicketClaim>, IdentityError>>;
    fn forget_unrecorded_computer_tokens<'a>(
        &'a self,
        recorded: &'a [Id],
    ) -> BoxFuture<'a, Result<usize, IdentityError>>;
    fn record_computer_token<'a>(
        &'a self,
        computer: Id,
        credential: &'a str,
    ) -> BoxFuture<'a, Result<(), IdentityError>>;
    fn ensure_computer_token<'a>(
        &'a self,
        computer: Id,
        credential: &'a str,
    ) -> BoxFuture<'a, Result<(), IdentityError>>;
    fn forget_computer_token<'a>(
        &'a self,
        credential: &'a str,
    ) -> BoxFuture<'a, Result<(), IdentityError>>;
    fn revoke_computer(&self, computer: Id) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn authenticate_computer<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Id>, IdentityError>>;
    fn recorded_answer<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
    ) -> BoxFuture<'a, Result<Option<Value>, IdentityError>>;
    fn has_accounts(&self) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn create_owner<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>>;
    fn create_owner_with<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>>;

    fn create_invited<'a>(
        &'a self,
        id: Id,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>>;
    fn create_invited_with<'a>(
        &'a self,
        id: Id,
        display_name: &'a str,
        password: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>>;
    fn login<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>>;
    fn login_with<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<Login, IdentityError>>;
    fn owner_account(&self) -> BoxFuture<'_, Result<Option<Account>, IdentityError>>;
    fn account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn forget_account(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn set_role(&self, account: Id, role: Role) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn sync_roles<'a>(
        &'a self,
        roles: &'a [(Id, Role)],
    ) -> BoxFuture<'a, Result<usize, IdentityError>>;
    fn change_password_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        current_session: Id,
        current_password: &'a str,
        new_password: &'a str,
    ) -> BoxFuture<'a, Result<Value, IdentityError>>;
    fn set_authenticator_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        sealed: &'a [u8],
    ) -> BoxFuture<'a, Result<AuthenticatorStarted, IdentityError>>;
    fn account_by_name<'a>(
        &'a self,
        display_name: &'a str,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>>;
    fn add_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        passkey: &'a str,
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<i64, IdentityError>>;
    fn finish_passkey_sign_in<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
        client: SessionClient,
        update: PasskeyUpdate<'a>,
    ) -> BoxFuture<'a, Result<String, IdentityError>>;
    fn passkeys(&self, account: Id) -> BoxFuture<'_, Result<Vec<StoredPasskey>, IdentityError>>;
    fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> BoxFuture<'_, Result<Vec<PasskeyView>, IdentityError>>;

    fn rename_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, IdentityError>>;
    fn remove_passkey<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, IdentityError>>;
    fn passkey_owner<'a>(
        &'a self,
        credential_id: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<Id>, IdentityError>>;
    fn authenticator(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<AuthenticatorSeed>, IdentityError>>;
    fn confirm_authenticator_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        sealed: &'a [u8],
        step: u64,
    ) -> BoxFuture<'a, Result<AuthenticatorChange, IdentityError>>;
    fn remove_authenticator_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        caller: Id,
        user: Id,
        sealed: Option<&'a [u8]>,
        step: Option<u64>,
    ) -> BoxFuture<'a, Result<AuthenticatorChange, IdentityError>>;
    fn confirmed_authenticators(
        &self,
    ) -> BoxFuture<'_, Result<std::collections::HashSet<Id>, IdentityError>>;
    fn finish_sign_in<'a>(
        &'a self,
        account: Id,
        client: SessionClient,
        password_hash: &'a str,
        sealed: &'a [u8],
        step: u64,
    ) -> BoxFuture<'a, Result<String, IdentityError>>;
    fn delegated_account<'a>(
        &'a self,
        issuer: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>>;
    fn delegated_accounts<'a>(
        &'a self,
        issuer: &'a str,
    ) -> BoxFuture<'a, Result<HashMap<String, Id>, IdentityError>>;
    fn create_delegated_account<'a>(
        &'a self,
        issuer: &'a str,
        subject: &'a str,
        display_name: &'a str,
        role: Role,
    ) -> BoxFuture<'a, Result<Account, IdentityError>>;
    fn ensure_delegated_session<'a>(
        &'a self,
        account: Id,
        session: Id,
        token: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<(), IdentityError>>;
    fn forget_session(&self, session: Id) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn end_sessions_for_account(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn delegated_account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn delegated_subject(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<String>, IdentityError>>;
    fn begin_device_login<'a>(
        &'a self,
        source: &'a str,
        client: &'a str,
        token_hash: &'a [u8],
        poll_hash: &'a [u8],
    ) -> BoxFuture<'a, Result<DeviceLoginStart, IdentityError>>;
    fn device_login<'a>(
        &'a self,
        device: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<Option<DeviceLoginState>, IdentityError>>;
    fn device_login_preview<'a>(
        &'a self,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<DeviceLoginPreview>, IdentityError>>;
    fn deny_device_login<'a>(
        &'a self,
        code: &'a str,
        command: Id,
    ) -> BoxFuture<'a, Result<(), IdentityError>>;
    fn device_denial_for_command<'a>(
        &'a self,
        command: Id,
        code: &'a str,
    ) -> BoxFuture<'a, Result<bool, IdentityError>>;
    fn approve_device_login<'a>(
        &'a self,
        code: &'a str,
        owner: Id,
        command: Id,
    ) -> BoxFuture<'a, Result<Account, IdentityError>>;
    fn device_approval_for_command<'a>(
        &'a self,
        command: Id,
        code: &'a str,
        owner: Id,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>>;
    fn device_login_by_command(
        &self,
        command: Id,
    ) -> BoxFuture<'_, Result<Option<Account>, IdentityError>>;
    fn reserve_invitation<'a>(
        &'a self,
        secret: &'a str,
        account: Id,
    ) -> BoxFuture<'a, Result<bool, IdentityError>>;
    fn finalize_invitation(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn release_invitation(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn invitation_claims(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn create_invitation(
        &self,
        id: Id,
        created_by: Id,
    ) -> BoxFuture<'_, Result<(Invitation, Option<String>), IdentityError>>;

    fn create_invitation_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        created_by: Id,
        administers: bool,
        label: &'a str,
    ) -> BoxFuture<'a, Result<InvitationCreated, IdentityError>>;
    fn invitations(&self) -> BoxFuture<'_, Result<Vec<Invitation>, IdentityError>>;
    fn revoke_invitation(&self, invitation: Id) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn revoke_invitation_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        created_by: Id,
        invitation: Id,
        administers: bool,
    ) -> BoxFuture<'a, Result<InvitationRevoked, IdentityError>>;
    fn pending_notices(&self) -> BoxFuture<'_, Result<Vec<InvitationNotice>, IdentityError>>;
    fn clear_notice(&self, command: Id) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn begin_pairing<'a>(
        &'a self,
        machine: &'a str,
        workspace: &'a str,
        token: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<PairingStart, IdentityError>>;
    fn begin_pairing_from<'a>(
        &'a self,
        source: &'a str,
        machine: &'a str,
        workspace: &'a str,
        token: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<PairingStart, IdentityError>>;
    fn pairing<'a>(
        &'a self,
        device: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingState>, IdentityError>>;
    fn pairing_request<'a>(
        &'a self,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingRequest>, IdentityError>>;
    fn reserve_pairing<'a>(
        &'a self,
        code: &'a str,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'a, Result<bool, IdentityError>>;
    fn finalize_pairing(
        &self,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn release_pairing(
        &self,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>>;

    fn pairing_claims(&self) -> BoxFuture<'_, Result<Vec<PairingClaim>, IdentityError>>;

    fn authenticate<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>>;
    fn authenticate_session<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Authenticated>, IdentityError>>;
    fn live_session_ids(
        &self,
    ) -> BoxFuture<'_, Result<std::collections::HashSet<Id>, IdentityError>>;
    fn session_exists(
        &self,
        account: Id,
        session: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn session_is_live(
        &self,
        account: Id,
        session: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn sessions(&self, account: Id) -> BoxFuture<'_, Result<Vec<Session>, IdentityError>>;
    fn end_session(&self, account: Id, session: Id) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn end_all_sessions(
        &self,
        account: Id,
        caller: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn revoke_session_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        caller: Id,
        session: Id,
    ) -> BoxFuture<'a, Result<Value, IdentityError>>;
    fn revoke_all_sessions_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        caller: Id,
    ) -> BoxFuture<'a, Result<Value, IdentityError>>;
    fn issue_session(
        &self,
        account: Id,
        client: SessionClient,
    ) -> BoxFuture<'_, Result<(String, Session), IdentityError>>;
}

pub(crate) trait IdentityBackendInternal: IdentityBackend + Send + Sync {
    #[cfg(feature = "test-support")]
    fn add_account_for_test<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<Account, IdentityError>>;

    #[cfg(feature = "test-support")]
    fn passkey_views_at(
        &self,
        account: Id,
        current_session: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<Vec<PasskeyView>, IdentityError>>;

    #[cfg(feature = "test-support")]
    fn create_invitation_at<'a>(
        &'a self,
        id: Id,
        created_at: i64,
        created_by: Id,
        label: &'a str,
    ) -> BoxFuture<'a, Result<(Invitation, Option<String>), IdentityError>>;

    #[cfg(feature = "test-support")]
    fn expire_pairing_for_test(
        &self,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'_, Result<(), IdentityError>>;

    #[cfg(feature = "test-support")]
    fn begin_pairing_at<'a>(
        &'a self,
        now: i64,
        source: &'a str,
        machine: &'a str,
        workspace: &'a str,
        token: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<PairingStart, IdentityError>>;

    #[cfg(feature = "test-support")]
    fn pairing_at<'a>(
        &'a self,
        now: i64,
        device: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingState>, IdentityError>>;

    #[cfg(feature = "test-support")]
    fn pairing_request_at<'a>(
        &'a self,
        now: i64,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingRequest>, IdentityError>>;

    #[cfg(feature = "test-support")]
    fn reserve_pairing_at<'a>(
        &'a self,
        now: i64,
        code: &'a str,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'a, Result<bool, IdentityError>>;
}

/// The Space's accounts, their tokens, its invitations, and its paired
/// Computers.
pub struct Identity {
    backend: Arc<dyn IdentityBackendInternal>,
    #[cfg(feature = "test-support")]
    pub(crate) sqlite: Option<Arc<sqlite::SqliteIdentity>>,
}

impl Identity {
    /// Opens the Identity tables in the process-wide PostgreSQL pool.
    #[cfg(feature = "postgres")]
    #[cfg(test)]
    pub(crate) async fn open_postgres(
        pool: sqlx::PgPool,
        space_id: Id,
    ) -> Result<Self, IdentityError> {
        let backend: Arc<dyn IdentityBackendInternal> =
            Arc::new(postgres::PostgresIdentity::open_postgres(pool, space_id).await?);
        Ok(Self::from_backend(backend))
    }

    /// Opens Identity access with the Record's acquired fencing token.
    #[cfg(feature = "postgres")]
    pub(crate) async fn open_postgres_fenced(
        pool: sqlx::PgPool,
        space_id: Id,
        fencing_token: u64,
    ) -> Result<Self, IdentityError> {
        let backend: Arc<dyn IdentityBackendInternal> = Arc::new(
            postgres::PostgresIdentity::open_postgres_fenced(pool, space_id, fencing_token).await?,
        );
        Ok(Self::from_backend(backend))
    }

    /// Opens the identity tables in a home.
    pub async fn open(home: &Home) -> Result<Self, IdentityError> {
        let sqlite = Arc::new(sqlite::SqliteIdentity::open(home).await?);
        let backend: Arc<dyn IdentityBackendInternal> = sqlite.clone();
        let identity = Self::from_backend(backend);
        #[cfg(feature = "test-support")]
        let identity = Identity {
            sqlite: Some(sqlite),
            ..identity
        };
        Ok(identity)
    }

    /// Wraps an already opened backend.
    pub(crate) fn from_backend(backend: Arc<dyn IdentityBackendInternal>) -> Self {
        Self {
            backend,
            #[cfg(feature = "test-support")]
            sqlite: None,
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn add_account_for_test(
        &self,
        display_name: &str,
        password: &str,
    ) -> Result<Account, IdentityError> {
        self.backend
            .add_account_for_test(display_name, password)
            .await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn passkey_views_at(
        &self,
        account: Id,
        current_session: Id,
        now: i64,
    ) -> Result<Vec<PasskeyView>, IdentityError> {
        self.backend
            .passkey_views_at(account, current_session, now)
            .await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn create_invitation_at(
        &self,
        id: Id,
        created_at: i64,
        created_by: Id,
        label: &str,
    ) -> Result<(Invitation, Option<String>), IdentityError> {
        self.backend
            .create_invitation_at(id, created_at, created_by, label)
            .await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn expire_pairing_for_test(
        &self,
        owner: Id,
        computer: Id,
    ) -> Result<(), IdentityError> {
        self.backend.expire_pairing_for_test(owner, computer).await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn begin_pairing_at(
        &self,
        now: i64,
        source: &str,
        machine: &str,
        workspace: &str,
        token: &str,
        poll_secret: &str,
    ) -> Result<PairingStart, IdentityError> {
        self.backend
            .begin_pairing_at(now, source, machine, workspace, token, poll_secret)
            .await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn pairing_at(
        &self,
        now: i64,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<PairingState>, IdentityError> {
        self.backend.pairing_at(now, device, poll_secret).await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn pairing_request_at(
        &self,
        now: i64,
        code: &str,
    ) -> Result<Option<PairingRequest>, IdentityError> {
        self.backend.pairing_request_at(now, code).await
    }

    #[cfg(feature = "test-support")]
    pub(crate) async fn reserve_pairing_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        self.backend
            .reserve_pairing_at(now, code, owner, computer)
            .await
    }

    /// Signs the account in for a passed assertion, keeping the credential
    /// the assertion moved in the same transaction.
    pub async fn finish_passkey_sign_in<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
        client: SessionClient,
        update: impl FnOnce(&str) -> Result<Option<String>, IdentityError> + Send + 'a,
    ) -> Result<String, IdentityError> {
        self.backend
            .finish_passkey_sign_in(account, credential_id, client, Box::new(update))
            .await
    }
}

impl Deref for Identity {
    type Target = dyn IdentityBackend;

    fn deref(&self) -> &Self::Target {
        self.backend.as_ref()
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn now() -> i64 {
    Timestamp::now().as_microseconds()
}

fn normalize_code(code: &str) -> String {
    // A User may type the code the way it was shown: `XXXX-XXXX`, with the
    // dash and any spaces. The hash names the eight letters alone.
    code.chars()
        .filter(|character| *character != '-' && !character.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

fn random_code() -> String {
    let mut rng = rand::rng();

    (0..CODE_CHARS)
        .map(|_| CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())] as char)
        .collect()
}

fn random_base64(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    rand::rng().fill_bytes(&mut value);

    URL_SAFE_NO_PAD.encode(value)
}

/// Accounts or sign-in failed.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// Another Pod acquired a newer fencing token.
    #[error("this process no longer owns this Space")]
    Fenced,
    /// The database failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// The schema could not be created.
    #[error("schema error: {0}")]
    Schema(#[from] schema::SchemaError),
    /// A password could not be hashed.
    #[error("password hash error: {0}")]
    Hash(#[from] argon2::password_hash::Error),
    /// The name is empty or too long.
    #[error("display name is empty or too long")]
    InvalidName,
    /// The password is too short.
    #[error("password is shorter than {MIN_PASSWORD_BYTES} bytes")]
    WeakPassword,
    /// Another account already uses the name.
    #[error("display name is taken")]
    NameTaken,
    /// A command identifier was used for a different request.
    #[error("the command was used for a different request")]
    CommandConflict,
    /// The credential is already registered.
    #[error("that passkey is already registered")]
    PasskeyTaken,
    /// The credential a ceremony verified is no longer on the account.
    #[error("that passkey is no longer on the account")]
    PasskeyMissing,
    /// The assertion's counter did not move the credential forward, so it is
    /// a replay or a clone.
    #[error("that passkey's counter did not move forward")]
    PasskeyReplayed,
    /// The account already holds as many passkeys as it may.
    #[error("this account holds its last passkey")]
    PasskeyLimit,
    /// The passkey name is too long or holds a character a list cannot show.
    #[error("passkey name is too long or holds an unprintable character")]
    InvalidPasskeyName,
    /// The caller may not make this change.
    #[error("not allowed")]
    Forbidden,
    /// The Space already has its first account.
    #[error("the Space already has its Space Owner")]
    AlreadyInitialized,
    /// The session making the request was ended before its transaction ran.
    #[error("this session was removed")]
    SessionEnded,
    /// The name or password does not match.
    #[error("invalid credentials")]
    InvalidCredentials,
    /// The password the caller gave for a change is not the account's.
    #[error("the current password is wrong")]
    WrongPassword,
    /// The session does not belong to the account, or it is gone.
    #[error("no such session")]
    SessionNotFound,
    /// A stored value does not decode.
    #[error("identity record is corrupt")]
    Corrupt,
    /// A pairing claim cannot be finished: its code row is gone, or its token
    /// already belongs to another Computer.
    #[error("the pairing claim cannot be finished")]
    ClaimNotFinishable,
    /// The machine's token already belongs to another claim or Computer.
    #[error("the machine token is already in use")]
    TokenTaken,
    /// Too many pairings are waiting for a User, globally or from one source.
    #[error("too many pairings are waiting for a User")]
    TooManyPending,
    /// A device code is unknown, already approved, expired, or out of tries.
    #[error("the device code is not usable")]
    InvalidDeviceCode,
    /// The account has a confirmed Authenticator, which a plain sign-in
    /// cannot answer.
    #[error("the account needs an Authenticator code")]
    CodeRequired,
    /// The password or the Authenticator changed after a challenge was
    /// issued, so the challenge admits no one.
    #[error("the sign-in changed since its challenge")]
    SignInChanged,
    /// The code's time step was already used, as a code is accepted once.
    #[error("the code was already used")]
    CodeUsed,
    /// The label an invitation was given is too long or holds a character a
    /// list cannot show.
    #[error("the invitation label is too long or holds an unprintable character")]
    InvalidLabel,
}

#[cfg(feature = "test-support")]
pub use sqlite::test_support;
