//! The `neha-connect/1:` code the shell hands over after a scan or a paste.
//!
//! The shell may pass either the bare code or the whole mixed QR URL
//! (`https://<host>/connect?pair=<nonce>#p2p=<code>`); both are accepted here so
//! the Kotlin side only has to recognize that a text *contains* a code, not
//! extract it perfectly. Only client codes are accepted: a Remote Local
//! Computer code pairs a desktop daemon and is refused before any network
//! activity.

use neha_p2p::codec::{ConnectCodeError, ConnectCodeV1};

use crate::error::FfiError;

/// Largest text accepted as a code; a real one is about 150 characters.
const MAX_RAW_CODE_BYTES: usize = 4096;

/// Extracts and decodes the client connect code in `raw`.
pub(crate) fn parse_client_code(raw: &str) -> Result<ConnectCodeV1, FfiError> {
    if raw.len() > MAX_RAW_CODE_BYTES {
        return Err(FfiError::invalid_connect_code(
            "the scanned text is too long to be a connect code",
        ));
    }
    let code = extract_connect_code(raw).ok_or_else(|| {
        FfiError::invalid_connect_code("the text does not contain a Neha connect code")
    })?;
    let code = ConnectCodeV1::decode(&code)
        .map_err(|error: ConnectCodeError| FfiError::invalid_connect_code(error.to_string()))?;
    if code.computer_pair {
        return Err(FfiError::invalid_connect_code(
            "this code pairs a Remote Local Computer and cannot be used on a phone",
        ));
    }
    Ok(code)
}

/// Returns the `neha-connect/1:` code inside a bare code or a mixed URL.
fn extract_connect_code(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with(neha_p2p::codec::CONNECT_CODE_PREFIX) {
        return Some(raw.to_owned());
    }
    let (_, fragment) = raw.split_once('#')?;
    fragment
        .split('&')
        .filter_map(|part| part.strip_prefix("p2p="))
        .map(percent_decode)
        .find(|decoded| decoded.starts_with(neha_p2p::codec::CONNECT_CODE_PREFIX))
}

/// Decodes `%XX` escapes; anything else, including a lone `%`, is kept as is.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha_p2p::codec::{ConnectCodeOptions, ConnectCodeV1};
    use neha_p2p::identity::P2pIdentity;

    fn issued(computer_pair: bool) -> String {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        ConnectCodeV1::issue(
            &space,
            ConnectCodeOptions {
                computer_pair,
                hints: vec!["192.168.1.20:4000".parse().unwrap()],
                ..ConnectCodeOptions::default()
            },
            1_800_000_000,
        )
        .unwrap()
        .encode()
        .unwrap()
    }

    #[test]
    fn accepts_a_bare_code_with_surrounding_whitespace() {
        let raw = issued(false);
        let code = parse_client_code(&format!("  {raw}\n")).unwrap();
        assert!(!code.computer_pair);
        assert_eq!(code.hints, vec!["192.168.1.20:4000".parse().unwrap()]);
    }

    #[test]
    fn accepts_the_code_inside_a_mixed_url_fragment() {
        let raw = issued(false);
        let encoded = raw.replace(':', "%3A");
        let mixed = format!("https://space.example/connect?pair=abc#p2p={encoded}&x=1");
        let code = parse_client_code(&mixed).unwrap();
        assert_eq!(code.encode().unwrap(), raw);

        let plain = format!("https://space.example/#p2p={raw}");
        assert_eq!(parse_client_code(&plain).unwrap().encode().unwrap(), raw);
    }

    #[test]
    fn rejects_other_text_and_computer_codes() {
        for raw in [
            "",
            "https://space.example/",
            "https://space.example/#pair=1",
            "not-a-code",
        ] {
            assert!(
                matches!(
                    parse_client_code(raw),
                    Err(FfiError::InvalidConnectCode { .. })
                ),
                "{raw:?} must be refused"
            );
        }
        assert!(matches!(
            parse_client_code(&issued(true)),
            Err(FfiError::InvalidConnectCode { reason })
                if reason.contains("Remote Local Computer")
        ));
        assert!(matches!(
            parse_client_code(&"x".repeat(MAX_RAW_CODE_BYTES + 1)),
            Err(FfiError::InvalidConnectCode { reason }) if reason.contains("too long")
        ));
        // A payload for another wire version is refused with the codec's reason.
        assert!(matches!(
            parse_client_code("neha-connect/1:Ag"),
            Err(FfiError::InvalidConnectCode { reason }) if reason.contains("version 2")
        ));
    }
}
