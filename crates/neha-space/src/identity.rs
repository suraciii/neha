//! Space-local Membership projections, paired Computers, and local tickets.
//!
//! Accounts, credentials, and Sessions belong to the Control Plane. This seam
//! keeps only the Account-to-Subject mapping and roles the Space Record needs,
//! plus Computer pairing and ticket state.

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
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::home::Home;
use crate::schema;

#[cfg(feature = "postgres")]
pub(crate) mod postgres;
pub(crate) mod sqlite;
pub(crate) mod ticket;

pub use crate::server::{Authenticated, DelegatedCredentialSource, Session, SessionClient};
pub use sqlite::account::{
    Account, MAX_DISPLAY_NAME_CHARS, MAX_PASSKEY_NAME_CHARS, MAX_PASSKEYS, MIN_PASSWORD_BYTES,
    normalize_passkey_name,
};
pub(crate) use sqlite::account::{hash_password, password_matches};
pub use sqlite::pairing::{
    MAX_CODE_TRIES, MAX_PENDING_PAIRINGS, MAX_PENDING_PER_SOURCE, PAIRING_POLL_SECS,
    PAIRING_TTL_SECS, PairingAttempts, PairingClaim, PairingRequest, PairingStart, PairingState,
};

/// A Host Session expires after thirty days without activity.
pub const SESSION_IDLE_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// A Host Session expires after one hundred eighty days regardless of activity.
pub const SESSION_AGE_TTL_SECS: i64 = 180 * 24 * 60 * 60;

/// One claimed local ticket and the User it admits.
pub type LocalTicketClaim = (Id, [u8; 32]);

/// The most unused local tickets one Owner may hold at once.
pub const MAX_LOCAL_TICKETS_PER_OWNER: i64 = 8;

/// The bytes of a random pairing device identifier.
const DEVICE_BYTES: usize = 16;

/// The characters of a pairing code.
const CODE_CHARS: usize = 8;

/// Base32 without the characters that look alike: `I` and `O`, `0` and `1`.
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

    fn owner_account(&self) -> BoxFuture<'_, Result<Option<Account>, IdentityError>>;
    fn account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn account_roles(&self) -> BoxFuture<'_, Result<HashMap<Id, Role>, IdentityError>>;
    fn forget_delegated_account(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>>;
    fn set_role(&self, account: Id, role: Role) -> BoxFuture<'_, Result<bool, IdentityError>>;
    fn sync_roles<'a>(
        &'a self,
        roles: &'a [(Id, Role)],
    ) -> BoxFuture<'a, Result<usize, IdentityError>>;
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
    fn delegated_account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>>;
    fn delegated_subject(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<String>, IdentityError>>;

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
}

pub(crate) trait IdentityBackendInternal: IdentityBackend + Send + Sync {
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

/// The Space's Membership projections and paired Computers.
pub struct Identity {
    backend: Arc<dyn IdentityBackendInternal>,
    #[cfg(feature = "test-support")]
    pub(crate) sqlite: Option<Arc<sqlite::SqliteIdentity>>,
}

impl Identity {
    /// Opens Identity access with the Record's exact writer lease.
    #[cfg(feature = "postgres")]
    pub(crate) async fn open_postgres_fenced(
        pool: sqlx::PgPool,
        space_id: Id,
        lease: crate::postgres::lease::SpaceLease,
    ) -> Result<Self, IdentityError> {
        let backend: Arc<dyn IdentityBackendInternal> = Arc::new(
            postgres::PostgresIdentity::open_postgres_fenced(pool, space_id, lease).await?,
        );
        Ok(Self::from_backend(backend))
    }

    /// Opens the Membership and pairing tables in a home.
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
}

impl Deref for Identity {
    type Target = dyn IdentityBackend;

    fn deref(&self) -> &Self::Target {
        self.backend.as_ref()
    }
}

pub(crate) fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub(crate) fn now() -> i64 {
    Timestamp::now().as_microseconds()
}

pub(crate) fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|character| *character != '-' && !character.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Returns a code the way a User types it, with its hyphen after four
/// characters. A value of another length is returned normalized and ungrouped.
pub(crate) fn display_code(code: &str) -> String {
    let normalized = normalize_code(code);
    if normalized.len() == CODE_CHARS && normalized.is_ascii() {
        format!("{}-{}", &normalized[..4], &normalized[4..])
    } else {
        normalized
    }
}

pub(crate) fn random_code() -> String {
    let mut rng = rand::rng();
    (0..CODE_CHARS)
        .map(|_| CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())] as char)
        .collect()
}

pub(crate) fn random_base64(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    rand::rng().fill_bytes(&mut value);
    URL_SAFE_NO_PAD.encode(value)
}

/// Membership or pairing storage failed.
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
    /// Another Account already uses the name.
    #[error("display name is taken")]
    NameTaken,
    /// The credential is already registered.
    #[error("that passkey is already registered")]
    PasskeyTaken,
    /// The credential a ceremony verified is no longer on the Account.
    #[error("that passkey is no longer on the account")]
    PasskeyMissing,
    /// The assertion's counter did not move the credential forward.
    #[error("that passkey's counter did not move forward")]
    PasskeyReplayed,
    /// The Account already holds as many passkeys as it may.
    #[error("this account holds its last passkey")]
    PasskeyLimit,
    /// The passkey name cannot be shown unambiguously.
    #[error("passkey name is too long or holds an unprintable character")]
    InvalidPasskeyName,
    /// The password is too short.
    #[error("password is shorter than {MIN_PASSWORD_BYTES} bytes")]
    WeakPassword,
    /// The caller may not make this change.
    #[error("not allowed")]
    Forbidden,
    /// The Space already has its first Account.
    #[error("the Space already has its Space Owner")]
    AlreadyInitialized,
    /// A stored value does not decode.
    #[error("identity record is corrupt")]
    Corrupt,
    /// A pairing claim cannot be finished.
    #[error("the pairing claim cannot be finished")]
    ClaimNotFinishable,
    /// The machine's token already belongs to another claim or Computer.
    #[error("the machine token is already in use")]
    TokenTaken,
    /// Too many pairings are waiting for a User.
    #[error("too many pairings are waiting for a User")]
    TooManyPending,
}

#[cfg(feature = "test-support")]
pub use sqlite::test_support;
