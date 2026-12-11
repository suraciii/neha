//! The Control Plane session authority every Space runs under.
//!
//! The authoritative seam types live in [`crate::seam`] so lower modules do
//! not depend on `server`; this module re-exports them for callers under
//! `server`.

#[cfg(not(any(test, feature = "test-support")))]
pub use crate::seam::UnavailableSessionAuthority;
pub use crate::seam::{
    Authenticated, BoxFuture, DELEGATED_ISSUER, DelegatedCredentialSource, DelegatedIdentity,
    DelegatedSignIn, Session, SessionAuthority, SessionClient,
};
