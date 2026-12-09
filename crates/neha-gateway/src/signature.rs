//! The Gateway request signature shared with the Space verifier.

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::Method;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// The HTTP header that carries one Gateway signature.
pub const HEADER: &str = "x-neha-gateway-signature";
/// The accepted clock window in seconds.
pub const WINDOW_SECONDS: i64 = 30;

/// One deployment's Gateway HMAC credential.
pub struct GatewaySignature {
    secret: Vec<u8>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl fmt::Debug for GatewaySignature {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GatewaySignature")
            .field("configured", &true)
            .finish_non_exhaustive()
    }
}

impl GatewaySignature {
    /// Builds a signer from the deployment's secret bytes.
    #[must_use]
    pub fn new(secret: impl Into<Vec<u8>>) -> Self {
        Self {
            secret: secret.into(),
            now: Arc::new(unix_now),
        }
    }

    /// Signs the method, raw path and query, Host, and current Unix timestamp.
    #[must_use]
    pub fn sign(&self, method: &Method, target: &str, host: &str) -> String {
        let timestamp = (self.now)();
        let signature = self.mac(method, target, host, timestamp);
        format!("t={timestamp},v={}", hex(&signature))
    }

    /// Verifies one header value with the same byte format as the Space.
    #[must_use]
    pub fn verifies(&self, method: &Method, target: &str, host: &str, value: &str) -> bool {
        let Some((timestamp, signature)) = value.split_once(',') else {
            return false;
        };
        let Some(timestamp) = timestamp.strip_prefix("t=") else {
            return false;
        };
        let Some(signature) = signature.strip_prefix("v=") else {
            return false;
        };
        if signature.len() != 64 || !signature.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(timestamp) = timestamp.parse::<i64>() else {
            return false;
        };
        let now = (self.now)();
        if timestamp < now.saturating_sub(WINDOW_SECONDS)
            || timestamp > now.saturating_add(WINDOW_SECONDS)
        {
            return false;
        }
        let supplied = decode_hex(signature);
        let expected = self.mac(method, target, host, timestamp);
        bool::from(expected.as_slice().ct_eq(&supplied))
    }

    fn mac(&self, method: &Method, target: &str, host: &str, timestamp: i64) -> [u8; 32] {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC accepts any key size");
        mac.update(format!("{method} {target}\n{timestamp}\n{host}").as_bytes());
        mac.finalize().into_bytes().into()
    }
}

#[cfg(test)]
impl GatewaySignature {
    fn with_clock(secret: impl Into<Vec<u8>>, now: i64) -> Self {
        Self {
            secret: secret.into(),
            now: Arc::new(move || now),
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

fn decode_hex(value: &str) -> [u8; 32] {
    let mut output = [0_u8; 32];
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    debug_assert!(remainder.is_empty());
    for (byte, pair) in output.iter_mut().zip(pairs) {
        *byte = (hex_digit(pair[0]) << 4) | hex_digit(pair[1]);
    }
    output
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => unreachable!("the caller validated hexadecimal input"),
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{GatewaySignature, WINDOW_SECONDS};
    use axum::http::Method;
    use hmac::{KeyInit as _, Mac as _};

    #[test]
    fn signatures_match_the_space_verifier_byte_format() {
        let signer = GatewaySignature::new(b"gateway secret");
        let method = Method::POST;
        let target = "/internal/spaces/01890a5d-ac96-774b-bcce-b302099a8057/wake?x=1";
        let host = "neha-gateway.neha-system.svc.cluster.local:7337";
        let signed = signer.sign(&method, target, host);
        let (timestamp, _) = signed.split_once(',').unwrap();
        let timestamp = timestamp.strip_prefix("t=").unwrap();
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"gateway secret").unwrap();
        mac.update(format!("{method} {target}\n{timestamp}\n{host}").as_bytes());
        let expected = hex(&mac.finalize().into_bytes());
        assert!(signed.ends_with(&expected));
        assert!(signer.verifies(&method, target, host, &signed));
        assert!(!signer.verifies(&Method::GET, target, host, &signed));
        assert!(!signer.verifies(&method, "/changed", host, &signed));
        assert!(!signer.verifies(&method, target, "other.example", &signed));
    }

    #[test]
    fn stale_and_malformed_signatures_are_refused() {
        // Pin the clock: reading a real clock twice can cross a second between
        // the expected timestamp and the verifier and make the boundary flake.
        let now = 1_700_000_000;
        let signer = GatewaySignature::with_clock(b"gateway secret", now);
        let method = Method::GET;
        for timestamp in [now - WINDOW_SECONDS - 1, now + WINDOW_SECONDS + 1] {
            let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"gateway secret").unwrap();
            mac.update(format!("GET /\n{timestamp}\nneha.example").as_bytes());
            let value = format!("t={timestamp},v={}", hex(&mac.finalize().into_bytes()));
            assert!(!signer.verifies(&method, "/", "neha.example", &value));
        }
        for value in ["", "t=1", "x=1,v=00", "t=1,v=xyz", "t=1,v=00"] {
            assert!(!signer.verifies(&method, "/", "neha.example", value));
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
