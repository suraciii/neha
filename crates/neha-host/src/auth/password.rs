//! Control Plane password hashing and verification via Argon2id.

use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _, phc::PasswordHash};
use argon2::{Algorithm, Argon2, Params, Version};
use thiserror::Error;

/// The shortest password the Control Plane accepts.
pub const MIN_PASSWORD_BYTES: usize = 8;

/// Argon2id cost parameters for password hashing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasswordHashParams {
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
}

impl PasswordHashParams {
    /// Production Argon2id parameters (OWASP / `argon2` crate defaults: 19 MiB,
    /// 2 iterations, 1 lane).
    pub const PRODUCTION: Self = Self {
        m_cost_kib: Params::DEFAULT_M_COST,
        t_cost: Params::DEFAULT_T_COST,
        p_cost: Params::DEFAULT_P_COST,
    };

    /// Lightweight Argon2id parameters for test fixtures that hash passwords
    /// repeatedly. Verification reads cost parameters from the PHC string, so
    /// production hashes still verify unchanged.
    #[cfg(any(test, feature = "test-support"))]
    pub const FAST_FOR_TEST: Self = Self {
        m_cost_kib: 256,
        t_cost: 1,
        p_cost: 1,
    };

    /// Builds an Argon2id hasher with these cost parameters.
    #[must_use]
    pub fn hasher(self) -> Argon2<'static> {
        let params = Params::new(self.m_cost_kib, self.t_cost, self.p_cost, None)
            .expect("configured Argon2id parameters are valid");
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
    }

    /// Hashes a password with these Argon2id cost parameters.
    pub fn hash_password(self, password: &str) -> Result<String, PasswordHashError> {
        self.hasher()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
            .map_err(|error| PasswordHashError(error.to_string()))
    }
}

impl Default for PasswordHashParams {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

/// Password hashing failed.
#[derive(Debug, Error)]
#[error("password hash error: {0}")]
pub struct PasswordHashError(pub String);

/// Hashes a password with the production Argon2id parameters.
pub fn hash_password(password: &str) -> Result<String, PasswordHashError> {
    PasswordHashParams::PRODUCTION.hash_password(password)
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
            assert!(PasswordHashParams::PRODUCTION.m_cost_kib >= 19_456);
            assert!(PasswordHashParams::PRODUCTION.t_cost >= 2);
            assert!(PasswordHashParams::PRODUCTION.p_cost >= 1);
        }

        let prod_hash = hash_password("correct horse battery").unwrap();
        assert!(prod_hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(password_matches(&prod_hash, "correct horse battery"));
        assert!(!password_matches(&prod_hash, "wrong password"));

        let test_hash = PasswordHashParams::FAST_FOR_TEST
            .hash_password("correct horse battery")
            .unwrap();
        assert!(test_hash.starts_with("$argon2id$v=19$m=256,t=1,p=1$"));
        assert!(password_matches(&test_hash, "correct horse battery"));
        assert!(!password_matches(&test_hash, "wrong password"));
        assert!(!password_matches("not-a-phc-hash", "correct horse battery"));
    }
}
