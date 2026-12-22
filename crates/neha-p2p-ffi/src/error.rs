//! The one error type the Kotlin side sees.
//!
//! Every message is safe to show to the person holding the phone and safe to
//! write to a log: no variant ever carries the pairing token, a relay token,
//! the bridge gate secret, or any part of a pairing response body.

/// Every failure the Android shell can observe.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum FfiError {
    /// A call argument is empty, malformed, or too long.
    #[error("{reason}")]
    InvalidArgument {
        /// What is wrong with the argument.
        reason: String,
    },
    /// The scanned or pasted text is not a usable `neha-connect/1:` client code.
    #[error("{reason}")]
    InvalidConnectCode {
        /// Why the code is not usable.
        reason: String,
    },
    /// The saved direct target JSON does not describe a reachable Space.
    #[error("{reason}")]
    InvalidTarget {
        /// Which part of the target is wrong.
        reason: String,
    },
    /// The P2P identity file could not be loaded, created, or removed.
    #[error("{reason}")]
    Identity {
        /// The file problem.
        reason: String,
    },
    /// The Space could not be reached or did not answer in time.
    #[error("{reason}")]
    Connect {
        /// What failed on the way to the Space.
        reason: String,
    },
    /// The Space refused the pairing; the reason is the Space's own message.
    #[error("{reason}")]
    PairingRefused {
        /// The Space's refusal message.
        reason: String,
    },
    /// The Space's answer was not a valid pairing response.
    #[error("{reason}")]
    Protocol {
        /// Which part of the answer is wrong.
        reason: String,
    },
    /// The local bridge could not start.
    #[error("{reason}")]
    Bridge {
        /// Why the listener or client failed.
        reason: String,
    },
}

impl FfiError {
    pub(crate) fn invalid_argument(reason: impl Into<String>) -> Self {
        Self::InvalidArgument {
            reason: reason.into(),
        }
    }

    pub(crate) fn invalid_connect_code(reason: impl Into<String>) -> Self {
        Self::InvalidConnectCode {
            reason: reason.into(),
        }
    }

    pub(crate) fn invalid_target(reason: impl Into<String>) -> Self {
        Self::InvalidTarget {
            reason: reason.into(),
        }
    }

    pub(crate) fn identity(reason: impl Into<String>) -> Self {
        Self::Identity {
            reason: reason.into(),
        }
    }

    pub(crate) fn connect(reason: impl Into<String>) -> Self {
        Self::Connect {
            reason: reason.into(),
        }
    }

    pub(crate) fn protocol(reason: impl Into<String>) -> Self {
        Self::Protocol {
            reason: reason.into(),
        }
    }

    pub(crate) fn bridge(reason: impl Into<String>) -> Self {
        Self::Bridge {
            reason: reason.into(),
        }
    }
}
