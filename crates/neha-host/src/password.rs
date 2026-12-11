//! Control Plane password hashing and verification via Argon2id.

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _, phc::PasswordHash};
use thiserror::Error;

/// The shortest password the Control Plane accepts.
pub const MIN_PASSWORD_BYTES: usize = 8;

/// Password hashing failed.
#[derive(Debug, Error)]
#[error("password hash error: {0}")]
pub struct PasswordHashError(pub(crate) String);

/// Hashes a password with Argon2id.
pub(crate) fn hash_password(password: &str) -> Result<String, PasswordHashError> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| PasswordHashError(error.to_string()))
}

/// Checks a password against a stored hash without revealing a bad hash.
pub(crate) fn password_matches(stored: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}
