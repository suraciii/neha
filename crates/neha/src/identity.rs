//! Shared identity limits, pairing-code helpers, and storage error vocabulary.
//!
//! Space-local Membership, pairing, and ticket storage stay in the Space; the
//! bounds and encodings every caller must agree on live here.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use thiserror::Error;

use crate::schema::SchemaError;

/// The longest display name a Membership accepts.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// How long a pairing code stays valid, in seconds.
pub const PAIRING_TTL_SECS: i64 = 900;

/// The time between two pairing polls a machine should observe.
pub const PAIRING_POLL_SECS: u64 = 2;

/// How many pairings may wait for a User at once.
///
/// A machine whose code nobody entered holds a slot until the code expires.
/// A source that fills the cap is refused rather than evicting another
/// source's waiting pairing, so one caller cannot lock a User out.
pub const MAX_PENDING_PAIRINGS: i64 = 16;

/// How many pairings one source address may wait with at once.
///
/// Starting is unauthenticated, so one machine must not fill the global
/// queue. A refused start tells the caller to try later.
pub const MAX_PENDING_PER_SOURCE: i64 = 2;

/// The most pairing attempts one address may make per minute.
pub const MAX_PAIR_ATTEMPTS: usize = 10;

/// The characters of a pairing code.
const CODE_CHARS: usize = 8;

/// The unambiguous characters a pairing code is drawn from.
#[doc(hidden)]
pub const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[doc(hidden)]
pub fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|character| *character != '-' && !character.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Returns a code the way a User types it, with its hyphen after four
/// characters. A value of another length is returned normalized and ungrouped.
#[doc(hidden)]
pub fn display_code(code: &str) -> String {
    let normalized = normalize_code(code);
    if normalized.len() == CODE_CHARS && normalized.is_ascii() {
        format!("{}-{}", &normalized[..4], &normalized[4..])
    } else {
        normalized
    }
}

#[doc(hidden)]
pub fn random_base64(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    rand::rng().fill_bytes(&mut value);
    URL_SAFE_NO_PAD.encode(value)
}

/// Returns a fresh human-typed pairing or device code.
#[doc(hidden)]
pub fn random_code() -> String {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    (0..CODE_CHARS)
        .map(|_| CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())] as char)
        .collect()
}

/// Membership or pairing storage failed.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// Another Pod acquired a newer fencing token.
    #[error("this process no longer owns this Space")]
    Fenced,
    /// The database failed.
    #[error("database error: {0}")]
    Database(String),
    /// The schema could not be created.
    #[error("schema error: {0}")]
    Schema(#[from] SchemaError),
    /// The name is empty or too long.
    #[error("display name is empty or too long")]
    InvalidName,
    /// Another Account already uses the name.
    #[error("display name is taken")]
    NameTaken,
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
