//! Short-lived HMAC tickets for the Desktop update feed.
//!
//! Electron never holds the Computer Bearer token. When the Space forwards an
//! update to a Desktop-managed Computer it issues one ticket that authorizes
//! the `electron-updater` feed files for fifteen minutes; the Desktop sends it
//! as `Authorization: Bearer <ticket>` and the Space verifies it with a key
//! that only this Space's secret derives, so a ticket from one Space is
//! useless on another and a leaked ticket expires on its own.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroize;

/// How long one ticket authorizes feed downloads.
pub(super) const TICKET_TTL: Duration = Duration::from_secs(15 * 60);
/// The domain separator bound into every ticket's MAC.
const DOMAIN: &[u8] = b"neha-computer-update-desktop-ticket-v2\0";
/// The RFC 2104 MAC length: HMAC-SHA256.
const MAC_BYTES: usize = 32;
/// The longest ticket the verifier reads before refusing it.
const MAX_TICKET_CHARS: usize = 16 * 1024;
/// The most feed files one update ticket may authorize.
const MAX_TICKET_FILES: usize = 64;
/// The longest update request id a ticket may bind.
const MAX_REQUEST_ID_CHARS: usize = 128;

/// Why a ticket did not authorize a feed download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TicketError {
    /// The ticket is not one this Space issued, or was altered.
    Invalid,
    /// The ticket was valid but its fifteen minutes are over.
    Expired,
}

/// One feed file's verified identity, bound into every ticket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TicketFile {
    /// The lowercase hexadecimal SHA-256 named by the signed manifest.
    pub(crate) sha256: String,
    /// The exact byte count named by the signed manifest.
    pub(crate) size: u64,
}

#[derive(Serialize, Deserialize)]
struct TicketPayload {
    request_id: String,
    expires: u64,
    files: BTreeMap<String, TicketFile>,
}

/// The authenticated file allowlist one verified ticket carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedTicket {
    pub(crate) files: BTreeMap<String, TicketFile>,
}

/// The ticket-signing key derived from the Space's secret.
pub(super) struct TicketKey([u8; 32]);

impl TicketKey {
    pub(super) fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Issues one ticket bound to an update request and the exact feed files
    /// its signed release manifest declares.
    pub(super) fn issue(
        &self,
        now: u64,
        request_id: &str,
        files: &BTreeMap<String, TicketFile>,
    ) -> Result<String, TicketError> {
        let payload = TicketPayload {
            request_id: request_id.to_owned(),
            expires: now.saturating_add(TICKET_TTL.as_secs()),
            files: files.clone(),
        };
        validate_payload(&payload)?;
        let bytes = serde_json::to_vec(&payload).map_err(|_| TicketError::Invalid)?;
        let mac = self.mac(&bytes);
        let ticket = format!(
            "v2.{}.{}",
            URL_SAFE_NO_PAD.encode(bytes),
            URL_SAFE_NO_PAD.encode(mac)
        );
        (ticket.len() <= MAX_TICKET_CHARS)
            .then_some(ticket)
            .ok_or(TicketError::Invalid)
    }

    /// Verifies one ticket at `now`, both Unix seconds.
    pub(super) fn verify(&self, ticket: &str, now: u64) -> Result<VerifiedTicket, TicketError> {
        if ticket.len() > MAX_TICKET_CHARS {
            return Err(TicketError::Invalid);
        }
        let mut parts = ticket.split('.');
        let (Some("v2"), Some(payload), Some(mac), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(TicketError::Invalid);
        };
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| TicketError::Invalid)?;
        let payload: TicketPayload =
            serde_json::from_slice(&bytes).map_err(|_| TicketError::Invalid)?;
        validate_payload(&payload)?;
        let mac = URL_SAFE_NO_PAD
            .decode(mac)
            .map_err(|_| TicketError::Invalid)?;
        if mac.len() != MAC_BYTES {
            return Err(TicketError::Invalid);
        }
        let mut engine = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.0)
            .expect("any key length initializes HMAC");
        engine.update(DOMAIN);
        engine.update(&bytes);
        // The expiry is checked only after the MAC, so a forged far-future
        // ticket reads as invalid rather than as a timing oracle.
        engine
            .verify_slice(&mac)
            .map_err(|_| TicketError::Invalid)?;
        if payload.expires <= now {
            return Err(TicketError::Expired);
        }
        Ok(VerifiedTicket {
            files: payload.files,
        })
    }

    fn mac(&self, payload: &[u8]) -> [u8; MAC_BYTES] {
        let mut engine = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.0)
            .expect("any key length initializes HMAC");
        engine.update(DOMAIN);
        engine.update(payload);
        engine.finalize().into_bytes().into()
    }
}

fn validate_payload(payload: &TicketPayload) -> Result<(), TicketError> {
    if payload.request_id.is_empty()
        || payload.request_id.len() > MAX_REQUEST_ID_CHARS
        || payload.request_id.chars().any(char::is_control)
        || payload.files.is_empty()
        || payload.files.len() > MAX_TICKET_FILES
    {
        return Err(TicketError::Invalid);
    }
    for (filename, file) in &payload.files {
        if !feed_filename_is_allowed(filename)
            || file.sha256.len() != 64
            || !file
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || file.size == 0
        {
            return Err(TicketError::Invalid);
        }
    }
    Ok(())
}

impl Drop for TicketKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// The current Unix second a ticket is checked against.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Returns the ticket one Desktop feed request carries.
///
/// The Bearer header is the carrier the Desktop uses; the dedicated header and
/// the `ticket` query parameter are accepted for clients that cannot set
/// headers on a plain download.
pub(crate) fn ticket_from_request(
    headers: &axum::http::HeaderMap,
    query: Option<&str>,
) -> Option<String> {
    if let Ok(Some(bearer)) = neha_net::credentials::request_credential(headers) {
        return Some(bearer.to_owned());
    }
    if let Some(value) = headers.get("x-neha-update-ticket")
        && let Ok(text) = value.to_str()
        && !text.is_empty()
    {
        return Some(text.to_owned());
    }
    let query = query?;
    let mut url = reqwest::Url::parse("http://neha.invalid/").ok()?;
    url.set_query(Some(query));
    url.query_pairs()
        .find(|(name, _)| name == "ticket")
        .map(|(_, value)| value.into_owned())
}

/// The feed file name patterns `electron-updater` asks a generic provider for.
const FEED_EXTENSIONS: &[&str] = &[
    "yml", "yaml", "exe", "blockmap", "dmg", "zip", "appimage", "deb", "rpm", "pacman",
];

/// Returns whether `name` is a Desktop feed file this Space may serve.
///
/// Only a bare file name with a known feed extension passes: no directories,
/// no traversal, no hidden files, and nothing a path or shell could interpret.
pub(super) fn feed_filename_is_allowed(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 || name.starts_with('.') {
        return false;
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return false;
    }
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    !extension.is_empty()
        && FEED_EXTENSIONS
            .iter()
            .any(|allowed| extension.eq_ignore_ascii_case(allowed))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use base64::Engine as _;

    use super::{
        TICKET_TTL, TicketError, TicketFile, TicketKey, feed_filename_is_allowed,
        ticket_from_request,
    };
    use axum::http::HeaderMap;

    const KEY: [u8; 32] = [3_u8; 32];

    fn files() -> BTreeMap<String, TicketFile> {
        BTreeMap::from([
            (
                "latest.yml".to_owned(),
                TicketFile {
                    sha256: "ab".repeat(32),
                    size: 100,
                },
            ),
            (
                "Neha-Setup.exe".to_owned(),
                TicketFile {
                    sha256: "cd".repeat(32),
                    size: 200,
                },
            ),
        ])
    }

    #[test]
    fn a_ticket_verifies_until_it_expires_and_for_its_issuer_only() {
        let key = TicketKey::new(KEY);
        let now = 1_800_000_000;
        let ticket = key.issue(now, "request-1", &files()).unwrap();
        assert_eq!(key.verify(&ticket, now).unwrap().files, files());
        assert_eq!(
            key.verify(&ticket, now + TICKET_TTL.as_secs() - 1)
                .unwrap()
                .files,
            files()
        );
        assert_eq!(
            key.verify(&ticket, now + TICKET_TTL.as_secs()),
            Err(TicketError::Expired),
            "the ticket dies exactly at its expiry"
        );
        assert_eq!(
            TicketKey::new([4_u8; 32]).verify(&ticket, now),
            Err(TicketError::Invalid),
            "another Space's key refuses it"
        );
        assert_ne!(
            key.issue(now, "request-1", &files()).unwrap(),
            key.issue(now, "request-2", &files()).unwrap(),
            "the request id is bound into the ticket"
        );
    }

    #[test]
    fn a_tampered_or_malformed_ticket_is_refused() {
        let key = TicketKey::new(KEY);
        let now = 1_800_000_000;
        let ticket = key.issue(now, "request-1", &files()).unwrap();
        let mut parts: Vec<String> = ticket.split('.').map(str::to_owned).collect();
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&parts[1])
            .unwrap();
        let mut payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        payload["request_id"] = serde_json::json!("request-2");
        parts[1] = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).unwrap());
        assert_eq!(key.verify(&parts.join("."), now), Err(TicketError::Invalid));

        let mut parts: Vec<String> = ticket.split('.').map(str::to_owned).collect();
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&parts[1])
            .unwrap();
        let mut payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        payload["files"]["latest.yml"]["sha256"] = serde_json::json!("ef".repeat(32));
        parts[1] = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).unwrap());
        assert_eq!(key.verify(&parts.join("."), now), Err(TicketError::Invalid));

        let mut flipped = ticket.clone();
        let last = flipped.pop().unwrap();
        flipped.push(if last == 'A' { 'B' } else { 'A' });
        assert_eq!(key.verify(&flipped, now), Err(TicketError::Invalid));
        for bad in [
            "",
            "v1",
            "v1.x.a.b",
            "v2.1.a.b",
            "v2.e30.bad",
            &"A".repeat(17 * 1024),
        ] {
            assert_eq!(key.verify(bad, now), Err(TicketError::Invalid), "{bad:?}");
        }
    }

    #[test]
    fn the_ticket_rides_the_bearer_header_a_dedicated_header_or_the_query() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer v1.tkt".parse().unwrap());
        assert_eq!(
            ticket_from_request(&headers, Some("ticket=v1.other")),
            Some("v1.tkt".to_owned()),
            "the Bearer header wins"
        );
        let mut headers = HeaderMap::new();
        headers.insert("x-neha-update-ticket", "v1.hdr".parse().unwrap());
        assert_eq!(
            ticket_from_request(&headers, None),
            Some("v1.hdr".to_owned())
        );
        let headers = HeaderMap::new();
        assert_eq!(
            ticket_from_request(&headers, Some("a=1&ticket=v1.q%2Ery")),
            Some("v1.q.ry".to_owned())
        );
        assert_eq!(ticket_from_request(&headers, Some("a=1")), None);
        assert_eq!(ticket_from_request(&headers, None), None);
    }

    #[test]
    fn only_bare_feed_file_names_are_served() {
        for good in [
            "latest.yml",
            "latest-mac.yml",
            "Neha-Setup-2026.12.1.exe",
            "Neha-Setup-2026.12.1.exe.blockmap",
            "Neha-2026.12.1-arm64.dmg",
            "neha-desktop_2026.12.1_amd64.deb",
            "Neha.AppImage",
        ] {
            assert!(feed_filename_is_allowed(good), "{good}");
        }
        for bad in [
            "",
            ".latest.yml",
            "latest.yml.exe.sh",
            "../latest.yml",
            "dir/latest.yml",
            "dir\\latest.yml",
            "latest yml",
            "latest",
            "manifest.json",
            "neha.tar.gz",
            &format!("{}.yml", "a".repeat(130)),
        ] {
            assert!(!feed_filename_is_allowed(bad), "{bad:?}");
        }
    }
}
