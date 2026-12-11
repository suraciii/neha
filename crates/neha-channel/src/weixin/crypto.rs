//! The AES-128-ECB media cipher of the iLink CDN.
//!
//! Media leaves and enters the channel as AES-128-ECB ciphertext with PKCS#7
//! padding. The CDN keys arrive in three encodings -- 32 hexadecimal
//! characters, base64 of the 16 raw bytes, or base64 of the 32 hexadecimal
//! characters -- and [`parse_aes_key`] accepts all three. Decryption validates
//! its input and never panics.

use aes::Aes128;
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit, consts::U16};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use data_encoding::HEXLOWER;
use md5::{Digest as _, Md5};

use crate::types::ChannelError;

/// The AES block size in bytes.
const BLOCK_BYTES: usize = 16;

/// Encrypts `plaintext` with AES-128-ECB and PKCS#7 padding.
pub fn encrypt(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(&Array::from(*key));
    let padding = BLOCK_BYTES - plaintext.len() % BLOCK_BYTES;
    let mut bytes = Vec::with_capacity(plaintext.len() + padding);
    bytes.extend_from_slice(plaintext);
    bytes.extend(std::iter::repeat_n(padding as u8, padding));
    for chunk in bytes.as_chunks_mut::<BLOCK_BYTES>().0 {
        let mut block = Array::<u8, U16>::from(*chunk);
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    bytes
}

/// Decrypts AES-128-ECB ciphertext and validates its PKCS#7 padding.
///
/// A length that is not a whole number of blocks, an empty input, a padding
/// byte outside `1..=16`, and a tail that does not repeat the padding byte all
/// return [`ChannelError::MediaDecrypt`].
pub fn decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, ChannelError> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(BLOCK_BYTES) {
        return Err(ChannelError::MediaDecrypt);
    }
    let cipher = Aes128::new(&Array::from(*key));
    let mut bytes = ciphertext.to_vec();
    for chunk in bytes.as_chunks_mut::<BLOCK_BYTES>().0 {
        let mut block = Array::<u8, U16>::from(*chunk);
        cipher.decrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    let padding = bytes[bytes.len() - 1] as usize;
    if padding == 0 || padding > BLOCK_BYTES {
        return Err(ChannelError::MediaDecrypt);
    }
    let tail = &bytes[bytes.len() - padding..];
    if tail.iter().any(|byte| *byte as usize != padding) {
        return Err(ChannelError::MediaDecrypt);
    }
    bytes.truncate(bytes.len() - padding);
    Ok(bytes)
}

/// Decodes an AES key from any of the three wire encodings.
///
/// The encodings are 32 hexadecimal characters, base64 of the 16 raw bytes,
/// and base64 of the 32 hexadecimal characters. Returns `None` when the value
/// matches none of them.
pub fn parse_aes_key(value: &str) -> Option<[u8; 16]> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(key) = key_from_hex(value) {
        return Some(key);
    }
    for engine in [&STANDARD, &STANDARD_NO_PAD] {
        if let Ok(decoded) = engine.decode(value)
            && let Some(key) = key_from_bytes(&decoded)
        {
            return Some(key);
        }
    }
    None
}

/// Returns the lowercase MD5 of `bytes`, as the upload request spells it.
pub(crate) fn md5_hex(bytes: &[u8]) -> String {
    HEXLOWER.encode(Md5::digest(bytes).as_slice())
}

/// Reads a key from 32 hexadecimal characters in either case.
fn key_from_hex(value: &str) -> Option<[u8; 16]> {
    if value.len() != 32 {
        return None;
    }
    let mut key = [0_u8; 16];
    for (index, pair) in value.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        key[index] = (high << 4) | low;
    }
    Some(key)
}

/// Reads a key from decoded base64 bytes.
fn key_from_bytes(bytes: &[u8]) -> Option<[u8; 16]> {
    if let Ok(key) = <[u8; 16]>::try_from(bytes) {
        return Some(key);
    }
    let text = std::str::from_utf8(bytes).ok()?;
    key_from_hex(text)
}

/// Decodes one hexadecimal digit.
fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 16] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f,
    ];

    fn decode_hex(value: &str) -> Vec<u8> {
        HEXLOWER.decode(value.as_bytes()).unwrap()
    }

    #[test]
    fn aes_128_ecb_matches_the_known_answer_vectors() {
        assert_eq!(
            encrypt(&KEY, b""),
            decode_hex("954f64f2e4e86e9eee82d20216684899")
        );
        assert_eq!(
            encrypt(&KEY, b"hello world"),
            decode_hex("9276fdf384f38518fa6c8310f191678d")
        );
    }

    #[test]
    fn encrypt_and_decrypt_round_trip_at_every_padding_length() {
        for plaintext in [
            Vec::new(),
            b"x".to_vec(),
            vec![0x5a; 15],
            vec![0x5a; 16],
            vec![0x5a; 17],
            vec![0x5a; 4096],
        ] {
            let ciphertext = encrypt(&KEY, &plaintext);
            assert_eq!(ciphertext.len() % BLOCK_BYTES, 0);
            assert!(ciphertext.len() > plaintext.len());
            assert_eq!(decrypt(&KEY, &ciphertext).unwrap(), plaintext);
        }
    }

    #[test]
    fn decrypt_refuses_bad_shapes_and_bad_padding() {
        // No block at all.
        assert!(matches!(
            decrypt(&KEY, &[]),
            Err(ChannelError::MediaDecrypt)
        ));
        // Not a whole number of blocks.
        assert!(matches!(
            decrypt(&KEY, &[0_u8; 17]),
            Err(ChannelError::MediaDecrypt)
        ));

        // A padding byte of 0 in the final block.
        let mut block = [0x10_u8; 16];
        block[15] = 0;
        assert!(matches!(
            decrypt(&KEY, &block_ciphertext(block)),
            Err(ChannelError::MediaDecrypt)
        ));

        // A padding byte above the block size.
        let block = [0x11_u8; 16];
        assert!(matches!(
            decrypt(&KEY, &block_ciphertext(block)),
            Err(ChannelError::MediaDecrypt)
        ));

        // A padding byte whose tail does not all repeat it.
        let mut block = [0x05_u8; 16];
        block[14] = 0x04;
        assert!(matches!(
            decrypt(&KEY, &block_ciphertext(block)),
            Err(ChannelError::MediaDecrypt)
        ));
    }

    /// Returns the encryption of one raw block, without extra padding.
    fn block_ciphertext(block: [u8; 16]) -> Vec<u8> {
        encrypt(&KEY, &block)[..BLOCK_BYTES].to_vec()
    }

    #[test]
    fn parse_aes_key_accepts_hex_and_both_base64_forms() {
        let hex = HEXLOWER.encode(&KEY);
        assert_eq!(parse_aes_key(&hex), Some(KEY));
        assert_eq!(parse_aes_key(&hex.to_ascii_uppercase()), Some(KEY));
        assert_eq!(parse_aes_key(&format!(" {hex} ")), Some(KEY));

        let raw = STANDARD.encode(KEY);
        assert_eq!(parse_aes_key(&raw), Some(KEY));

        let encoded_hex = STANDARD.encode(hex.as_bytes());
        assert_eq!(parse_aes_key(&encoded_hex), Some(KEY));

        let unpadded = STANDARD_NO_PAD.encode(KEY);
        assert_eq!(parse_aes_key(&unpadded), Some(KEY));
    }

    #[test]
    fn parse_aes_key_refuses_values_that_are_not_a_key() {
        assert_eq!(parse_aes_key(""), None);
        assert_eq!(parse_aes_key("not-a-key"), None);
        assert_eq!(parse_aes_key(&"0".repeat(31)), None);
        assert_eq!(parse_aes_key(&"g".repeat(32)), None);
        assert_eq!(parse_aes_key(&STANDARD.encode([0_u8; 15])), None);
        assert_eq!(
            parse_aes_key(&STANDARD.encode(b"not a hex key at all!!")),
            None
        );
    }

    #[test]
    fn md5_hex_matches_the_known_digest() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"hello world"), "5eb63bbbe01eeed093cb22bb8f5acdc3");
    }
}
