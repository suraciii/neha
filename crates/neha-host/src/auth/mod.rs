//! Control Plane authentication primitives: Argon2id passwords, passkeys,
//! TOTP Authenticators, and shared transient auth/rate-limit state.

pub mod authenticator;
pub mod passkey;
#[doc(hidden)]
pub mod password;
pub mod state;
