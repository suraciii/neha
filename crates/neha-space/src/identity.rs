//! Space-local Membership projections, paired Computers, and local tickets.
//!
//! Accounts, credentials, and Sessions belong to the Control Plane. The
//! identity tables and their SQL live in `neha_record_sql::identity`; this
//! module keeps the ticket files, the in-memory pairing attempt limiter, and
//! the Space-facing re-exports.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use neha::id::Id;

pub(crate) mod account;
pub mod ticket;

pub use crate::seam::{Authenticated, DelegatedCredentialSource, Session, SessionClient};
pub use account::Account;
pub use neha::identity::{
    IdentityError, MAX_DISPLAY_NAME_CHARS, MAX_PAIR_ATTEMPTS, MAX_PENDING_PAIRINGS,
    MAX_PENDING_PER_SOURCE, PAIRING_POLL_SECS, PAIRING_TTL_SECS, display_code, normalize_code,
    random_base64, random_code,
};
pub(crate) use neha_record_sql::identity::digest;
pub use neha_record_sql::identity::{
    Identity, LocalTicketClaim, MAX_CODE_TRIES, MAX_LOCAL_TICKETS_PER_OWNER, PairingClaim,
    PairingRequest, PairingStart, PairingState,
};

/// How many pairing-code attempts an Account may make before it is blocked.
const PAIRING_ATTEMPTS: usize = 10;
/// The window pairing attempts are counted over.
const PAIRING_WINDOW: Duration = Duration::from_secs(60);

/// The Space's memory of pairing attempts that are running or failed.
///
/// A pairing code is cheap to guess at if a caller may fire attempts in
/// parallel: two connections could both read a count below the limit and both
/// proceed. An attempt therefore takes its place before any asynchronous work
/// starts, and releases it once the attempt ends. Only failed attempts stay
/// counted for the window; a success frees its place at once.
///
/// The book lives in memory, so it resets when the Space restarts. Each
/// account has its own count; unrelated accounts never block one another.
#[derive(Default)]
pub struct PairingAttempts {
    /// Attempts that started and have not settle()d yet, by account.
    running: HashMap<Id, Vec<Instant>>,
    /// Failed attempts by account, inside the window.
    failures: HashMap<Id, Vec<Instant>>,
}

impl PairingAttempts {
    /// Takes one attempt place for an account before its lookup runs.
    ///
    /// Returns `false` when the account already has a full window of attempts
    /// or failed ones. The caller must call [`settle`](Self::settle) whatever
    /// the attempt's outcome, or its place stays taken until the window moves.
    pub(crate) fn reserve(&mut self, account: Id) -> bool {
        self.prune();
        let attempts = self.failures.get(&account).map_or(0, Vec::len)
            + self.running.get(&account).map_or(0, Vec::len);
        if attempts >= PAIRING_ATTEMPTS {
            return false;
        }
        self.running
            .entry(account)
            .or_default()
            .push(Instant::now());

        true
    }

    /// Releases the place [`reserve`](Self::reserve) took.
    ///
    /// A failed attempt stays counted for the window; a successful one or one
    /// whose lookup failed for a reason the User did not cause frees the place.
    pub(crate) fn settle(&mut self, account: Id, failed: bool) {
        if let Some(running) = self.running.get_mut(&account) {
            running.pop();
            if running.is_empty() {
                self.running.remove(&account);
            }
        }
        if failed {
            self.failures
                .entry(account)
                .or_default()
                .push(Instant::now());
        }
    }

    /// Drops attempts and failures that aged out of their window.
    fn prune(&mut self) {
        let now = Instant::now();
        self.running.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
        self.failures.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
    }
}

/// What the integration tests need from inside this module.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use neha_record_sql::identity::test_support::*;
}
