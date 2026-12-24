//! Control Plane password hashing and verification via Argon2id.

use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _, phc::PasswordHash};
use argon2::{Algorithm, Argon2, Params, Version};
use thiserror::Error;

/// The shortest password the Control Plane accepts.
pub const MIN_PASSWORD_BYTES: usize = 8;

/// Production Argon2id parameters (OWASP / `argon2` crate defaults: 19 MiB, 2 iterations, 1 lane).
#[cfg(any(test, not(feature = "test-support")))]
const PRODUCTION_M_COST_KIB: u32 = Params::DEFAULT_M_COST;
#[cfg(any(test, not(feature = "test-support")))]
const PRODUCTION_T_COST: u32 = Params::DEFAULT_T_COST;
#[cfg(any(test, not(feature = "test-support")))]
const PRODUCTION_P_COST: u32 = Params::DEFAULT_P_COST;

/// Lightweight Argon2id parameters used only in test and `test-support` builds
/// so debug test fixtures do not pay ~150 ms per password hash. Verification
/// reads cost parameters from the PHC string, so production hashes still verify
/// unchanged.
#[cfg(any(test, feature = "test-support"))]
const TEST_M_COST_KIB: u32 = 256;
#[cfg(any(test, feature = "test-support"))]
const TEST_T_COST: u32 = 1;
#[cfg(any(test, feature = "test-support"))]
const TEST_P_COST: u32 = 1;

#[cfg(any(test, not(feature = "test-support")))]
fn production_hasher() -> Argon2<'static> {
    let params = Params::new(
        PRODUCTION_M_COST_KIB,
        PRODUCTION_T_COST,
        PRODUCTION_P_COST,
        None,
    )
    .expect("production Argon2id parameters are valid");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

fn active_hasher() -> Argon2<'static> {
    #[cfg(any(test, feature = "test-support"))]
    {
        let params = Params::new(TEST_M_COST_KIB, TEST_T_COST, TEST_P_COST, None)
            .expect("test Argon2id parameters are valid");
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        production_hasher()
    }
}

/// Password hashing failed.
#[derive(Debug, Error)]
#[error("password hash error: {0}")]
pub struct PasswordHashError(pub String);

/// Hashes a password with Argon2id.
pub fn hash_password(password: &str) -> Result<String, PasswordHashError> {
    active_hasher()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| PasswordHashError(error.to_string()))
}

/// Checks a password against a stored hash without revealing a bad hash.
pub fn password_matches(stored: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_argon2_parameters_meet_owasp_floor_and_verify() {
        const {
            assert!(PRODUCTION_M_COST_KIB >= 19_456);
            assert!(PRODUCTION_T_COST >= 2);
            assert!(PRODUCTION_P_COST >= 1);
        }

        let prod_hash = production_hasher()
            .hash_password(b"correct horse battery")
            .unwrap()
            .to_string();
        assert!(prod_hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(password_matches(&prod_hash, "correct horse battery"));
        assert!(!password_matches(&prod_hash, "wrong password"));

        let test_hash = hash_password("correct horse battery").unwrap();
        assert!(password_matches(&test_hash, "correct horse battery"));
        assert!(!password_matches(&test_hash, "wrong password"));
        assert!(!password_matches("not-a-phc-hash", "correct horse battery"));
    }
}
