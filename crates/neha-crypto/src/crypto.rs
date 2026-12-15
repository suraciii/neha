//! The AES-256-GCM format shared by Vault, auxiliary-secret, and master-key
//! ciphertext.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::Rng as _;

/// The key length of the shared AES-256-GCM format, in bytes.
pub const KEY_BYTES: usize = 32;
/// The nonce length the shared AES-256-GCM format prepends, in bytes.
pub const NONCE_BYTES: usize = 12;

#[derive(Clone, Copy, Debug)]
#[doc(hidden)]
pub enum CryptoError {
    Key,
    Encrypt,
    Decrypt,
}

/// Seals `plaintext` as `nonce || ciphertext || tag`.
#[doc(hidden)]
pub fn seal(key: &[u8; KEY_BYTES], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::Key)?;
    let mut nonce = [0_u8; NONCE_BYTES];
    rand::rng().fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            aes_gcm::aead::Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| CryptoError::Encrypt)?;
    let mut bytes = Vec::with_capacity(NONCE_BYTES + sealed.len());
    bytes.extend_from_slice(&nonce);
    bytes.extend_from_slice(&sealed);
    Ok(bytes)
}

/// Opens `nonce || ciphertext || tag` only for the same key and associated data.
#[doc(hidden)]
pub fn open(key: &[u8; KEY_BYTES], sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() <= NONCE_BYTES {
        return Err(CryptoError::Decrypt);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_BYTES);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::Key)?;
    cipher
        .decrypt(
            &Nonce::try_from(nonce).map_err(|_| CryptoError::Decrypt)?,
            aes_gcm::aead::Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CryptoError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::{CryptoError, NONCE_BYTES, open, seal};

    #[test]
    fn sealed_bytes_open_only_with_the_same_key_and_aad() {
        let key = [5_u8; 32];
        let sealed = seal(&key, b"secret", b"scope").unwrap();
        assert!(sealed.len() > NONCE_BYTES);
        assert_ne!(sealed, seal(&key, b"secret", b"scope").unwrap());
        assert_eq!(open(&key, &sealed, b"scope").unwrap(), b"secret");
        assert!(matches!(
            open(&key, &sealed, b"other"),
            Err(CryptoError::Decrypt)
        ));
        assert!(matches!(
            open(&[6_u8; 32], &sealed, b"scope"),
            Err(CryptoError::Decrypt)
        ));
        assert!(matches!(
            open(&key, &sealed[..NONCE_BYTES], b"scope"),
            Err(CryptoError::Decrypt)
        ));
    }
}
