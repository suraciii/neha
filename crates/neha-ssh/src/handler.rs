//! The client handler that pins one SSH server key.

use std::fmt;
use std::sync::{Arc, Mutex};

use russh::client::Handler;
use russh::keys::{HashAlg, PublicKeyOrCertificate};

/// What one server key is, as a person reads it in a fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ServerKey {
    /// The OpenSSH `SHA256:<base64>` fingerprint.
    pub(super) fingerprint: String,
    /// The algorithm name, such as `ssh-ed25519`.
    pub(super) key_type: String,
}

/// Why a client connection failed before authentication.
#[derive(Debug)]
pub(super) enum ConnectError {
    /// The transport or key exchange failed.
    Transport(russh::Error),
    /// The server key did not match the pinned fingerprint.
    HostKeyMismatch {
        /// The fingerprint the record pins.
        expected: String,
        /// The fingerprint the server presented.
        actual: String,
    },
}

impl From<russh::Error> for ConnectError {
    fn from(error: russh::Error) -> Self {
        Self::Transport(error)
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // A transport error can name algorithms the host chose, so this
            // sentence is ours alone.
            Self::Transport(_) => formatter.write_str("the SSH connection failed"),
            Self::HostKeyMismatch { expected, actual } => write!(
                formatter,
                "the host key does not match the pinned fingerprint: expected {expected}, got {actual}"
            ),
        }
    }
}

/// Refuses a server key that is not the pinned one.
///
/// A handler built without a pin accepts the first key and records it, which is
/// how the first probe step learns a new host's fingerprint. Every connection
/// that sends a credential uses a pinned handler.
pub(super) struct PinnedHostKeyHandler {
    pinned: Option<String>,
    observed: Arc<Mutex<Option<ServerKey>>>,
}

impl PinnedHostKeyHandler {
    /// Builds a handler that accepts only one fingerprint.
    pub(super) fn pinned(fingerprint: impl Into<String>) -> Self {
        Self {
            pinned: Some(fingerprint.into()),
            observed: Arc::new(Mutex::new(None)),
        }
    }

    /// Builds a handler that accepts the first key and records it.
    pub(super) fn observe_only() -> Self {
        Self {
            pinned: None,
            observed: Arc::new(Mutex::new(None)),
        }
    }

    /// Records the observed key in a slot the caller shares.
    pub(super) fn sharing(mut self, observed: Arc<Mutex<Option<ServerKey>>>) -> Self {
        self.observed = observed;
        self
    }
}

impl Handler for PinnedHostKeyHandler {
    type Error = ConnectError;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let public_key = server_public_key.public_key();
        let observed = ServerKey {
            fingerprint: public_key.fingerprint(HashAlg::Sha256).to_string(),
            key_type: public_key.algorithm().to_string(),
        };
        if let Ok(mut slot) = self.observed.lock() {
            *slot = Some(observed.clone());
        }
        match &self.pinned {
            None => Ok(true),
            Some(expected) if expected == &observed.fingerprint => Ok(true),
            Some(expected) => Err(ConnectError::HostKeyMismatch {
                expected: expected.clone(),
                actual: observed.fingerprint,
            }),
        }
    }
}
