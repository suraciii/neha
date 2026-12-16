//! Space-side adapters wiring the Vault domain's ports to the Space's key and
//! protocol adapters.
//!
//! The Vault domain owns the selection, listing, and delivery rules; the
//! Space supplies the cryptographic open and the SSH key check through these
//! implementations.

use neha::id::Id;
use neha::surface::SshAuthInput;
use neha_vault::SecretString;

use crate::secrets::Secrets;

impl neha_vault::VaultSealer for Secrets {
    fn open_vault_value(
        &self,
        entry: Id,
        owner: Id,
        sealed: Id,
        ciphertext: &[u8],
    ) -> Result<SecretString, neha_vault::VaultOpenError> {
        Secrets::open_vault_value(self, entry, owner, sealed, ciphertext)
            .map_err(|_| neha_vault::VaultOpenError::Unreadable)
    }
}

/// Validates Vault SSH credentials through `neha-ssh`'s key check.
///
/// The Vault domain decides which fields an SSH credential exposes and the
/// error wording; this adapter connects its [`neha_vault::SshKeyValidator`]
/// port to the protocol adapter.
pub(crate) struct VaultSshKeyValidator;

impl neha_vault::SshKeyValidator for VaultSshKeyValidator {
    fn validate(&self, auth: &SshAuthInput) -> Result<(), String> {
        crate::ssh::secret_from_input(auth).map(|_| ())
    }
}
