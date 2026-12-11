//! Control Plane authentication primitives: Argon2id passwords, passkeys,
//! TOTP Authenticators, and shared transient auth/rate-limit state.

pub mod authenticator;
pub mod passkey;
pub(crate) mod password;
pub mod state;
