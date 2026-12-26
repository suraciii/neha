//! Signed release manifests shared by the release pipeline, Spaces, and
//! updating Computers.
//!
//! A manifest names one release's version, build id, protocol window, and
//! per-platform artifacts with their SHA-256 digests and sizes. The signed
//! input is the canonical JSON bytes prefixed with a domain-separation tag, so
//! a release signature can never be replayed as a signature for another
//! message.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer as _};
pub use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The domain-separation prefix prepended to canonical manifest bytes before
/// signing and verifying. It is not part of [`canonical_manifest_bytes`].
pub const MANIFEST_DOMAIN_PREFIX: &[u8] = b"neha-release-manifest-v1\0";

/// The Ed25519 public key that signs official release manifests.
///
/// Replace it only by a reviewed key-rotation change; while it is all zeros
/// (or not a valid Ed25519 point), [`official_verifying_key`] fails closed and
/// every official verification is refused.
///
/// Base64url: `sJ6B3lgPFK1zIzM98nqNH90O5vDQPQq3ZzdebM6Y1kg`
pub const OFFICIAL_RELEASE_PUBKEY: [u8; 32] = [
    0xb0, 0x9e, 0x81, 0xde, 0x58, 0x0f, 0x14, 0xad, 0x73, 0x23, 0x33, 0x3d, 0xf2, 0x7a, 0x8d, 0x1f,
    0xdd, 0x0e, 0xe6, 0xf0, 0xd0, 0x3d, 0x0a, 0xb7, 0x67, 0x37, 0x5e, 0x6c, 0xce, 0x98, 0xd6, 0x48,
];

/// The version and protocol window of one Space release, plus the artifacts a
/// Computer can download for it.
///
/// Artifacts are keyed by `"{target_triple}/{kind}"`, for example
/// `"x86_64-unknown-linux-gnu/cli"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    /// The release version, such as `2026.12.1`.
    pub version: String,
    /// The build identifier of the release artifacts.
    pub build_id: String,
    /// The Computer channel protocol version this release speaks.
    pub channel_version: u32,
    /// The oldest Computer channel protocol version this release accepts.
    pub min_channel_version: u32,
    /// The RFC 3339 timestamp at which the release was published.
    pub published_at: String,
    /// The downloadable artifacts keyed by `"{target_triple}/{kind}"`.
    pub artifacts: BTreeMap<String, ReleaseArtifact>,
}

/// One downloadable archive named by a release manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArtifact {
    /// The archive's filename, relative to the manifest's origin.
    pub filename: String,
    /// The lowercase hexadecimal SHA-256 digest of the archive's bytes.
    pub sha256: String,
    /// The archive's size in bytes.
    pub size: u64,
}

/// Where a Space obtained the release it distributes to Computers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSourceKind {
    /// The official upstream release, verified with the official key.
    Official,
    /// An operator-managed releases directory, verified with its configured key.
    Operator,
    /// The Space's own executable, trusted explicitly by the Computer owner.
    #[serde(alias = "self_binary")]
    TrustedSpaceBuild,
}

/// The JSON envelope served by `GET /api/computer/update/manifest`.
///
/// The signature covers only [`ReleaseManifest`]'s canonical bytes. The
/// download map is transport data: each value is a same-origin relative path
/// to the artifact for that manifest key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifestResponse {
    /// Which source served this release.
    pub source_kind: UpdateSourceKind,
    /// The signed release manifest.
    pub manifest: ReleaseManifest,
    /// The base64url Ed25519 signature over the manifest, absent only for
    /// [`UpdateSourceKind::TrustedSpaceBuild`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Same-origin relative download paths keyed by `"{target}/{kind}"`.
    pub artifacts: BTreeMap<String, String>,
}

/// A malformed manifest, artifact reference, or signature.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("release manifest version must not be empty")]
    EmptyVersion,
    #[error("release manifest build id must not be empty")]
    EmptyBuildId,
    #[error("release manifest published_at must not be empty")]
    EmptyPublishedAt,
    #[error(
        "release manifest channel_version {channel} is incompatible with min_channel_version {min}"
    )]
    ChannelWindow { channel: u32, min: u32 },
    #[error("release manifest must name at least one artifact")]
    NoArtifacts,
    #[error("invalid artifact key: {0:?}")]
    InvalidArtifactKey(String),
    #[error("invalid artifact filename for {key:?}: {filename:?}")]
    InvalidArtifactFilename { key: String, filename: String },
    #[error("invalid SHA-256 digest for artifact {key:?}")]
    InvalidSha256 { key: String },
    #[error("artifact {key:?} has zero size")]
    EmptyArtifact { key: String },
    #[error("invalid release manifest JSON: {0}")]
    Json(String),
    #[error("invalid base64url signature encoding")]
    SignatureEncoding,
    #[error("signature must be 64 bytes")]
    SignatureLength,
    #[error("release manifest signature does not verify")]
    SignatureMismatch,
    #[error("signing key must be 32 bytes, base64url or hex")]
    SigningKeyEncoding,
    #[error("invalid Ed25519 verifying key")]
    VerifyingKeyInvalid,
    #[error("official release public key is not configured")]
    OfficialKeyUnset,
    #[error("official release public key is invalid")]
    OfficialKeyInvalid,
}

/// Parses and validates a `manifest.json` document.
///
/// Unknown fields are rejected, so a signed document cannot smuggle fields
/// that the verifier does not cover.
pub fn parse_manifest(bytes: &[u8]) -> Result<ReleaseManifest, ManifestError> {
    let manifest: ReleaseManifest =
        serde_json::from_slice(bytes).map_err(|error| ManifestError::Json(error.to_string()))?;
    manifest.validate()?;
    Ok(manifest)
}

/// Returns the canonical JSON bytes of `manifest`, without the signing domain
/// prefix.
///
/// The bytes are compact UTF-8 JSON: fields in declaration order and artifact
/// keys sorted by the `BTreeMap`. Signatures and verifications cover
/// [`MANIFEST_DOMAIN_PREFIX`] followed by these bytes.
pub fn canonical_manifest_bytes(manifest: &ReleaseManifest) -> Result<Vec<u8>, ManifestError> {
    manifest.validate()?;
    serde_json::to_vec(manifest).map_err(|error| ManifestError::Json(error.to_string()))
}

/// Signs the canonical manifest bytes and returns the 64-byte Ed25519
/// signature as base64url without padding.
pub fn sign_manifest(
    manifest: &ReleaseManifest,
    signing_key: &SigningKey,
) -> Result<String, ManifestError> {
    let input = signing_input(manifest)?;
    let signature = signing_key.sign(&input);
    Ok(URL_SAFE_NO_PAD.encode(signature.to_bytes()))
}

/// Verifies a base64url Ed25519 signature over the canonical manifest bytes.
///
/// The manifest is validated first, so a malformed manifest is rejected even
/// when the signature decodes. Surrounding whitespace in `signature_b64` is
/// ignored so a signature read from a text file verifies.
pub fn verify_manifest(
    manifest: &ReleaseManifest,
    signature_b64: &str,
    verifying_key: &VerifyingKey,
) -> Result<(), ManifestError> {
    let input = signing_input(manifest)?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(signature_b64.trim())
        .map_err(|_| ManifestError::SignatureEncoding)?;
    if signature_bytes.len() != 64 {
        return Err(ManifestError::SignatureLength);
    }
    let signature =
        Signature::from_slice(&signature_bytes).map_err(|_| ManifestError::SignatureLength)?;
    verifying_key
        .verify_strict(&input, &signature)
        .map_err(|_| ManifestError::SignatureMismatch)
}

/// Decodes the official release verifying key.
///
/// Fails closed while [`OFFICIAL_RELEASE_PUBKEY`] is the placeholder or does
/// not decode to a valid Ed25519 point.
pub fn official_verifying_key() -> Result<VerifyingKey, ManifestError> {
    if OFFICIAL_RELEASE_PUBKEY == [0_u8; 32] {
        return Err(ManifestError::OfficialKeyUnset);
    }
    VerifyingKey::from_bytes(&OFFICIAL_RELEASE_PUBKEY)
        .map_err(|_| ManifestError::OfficialKeyInvalid)
}

/// Verifies a release manifest against the built-in official release key.
///
/// Fails closed when the official key is not configured or the signature does
/// not verify.
pub fn verify_official_manifest(
    manifest: &ReleaseManifest,
    signature_b64: &str,
) -> Result<(), ManifestError> {
    let verifying_key = official_verifying_key()?;
    verify_manifest(manifest, signature_b64, &verifying_key)
}

/// Decodes a 32-byte Ed25519 signing seed from base64url (without padding) or
/// 64 hexadecimal characters.
///
/// This is the format `NEHA_RELEASE_SIGNING_KEY` and the
/// `neha-release-manifest` bin use.
pub fn signing_key_from_text(text: &str) -> Result<SigningKey, ManifestError> {
    let seed = decode_32_byte_key(text).map_err(|_| ManifestError::SigningKeyEncoding)?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Decodes a 32-byte Ed25519 verifying key from base64url (without padding) or
/// 64 hexadecimal characters.
pub fn verifying_key_from_text(text: &str) -> Result<VerifyingKey, ManifestError> {
    let bytes = decode_32_byte_key(text)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| ManifestError::VerifyingKeyInvalid)
}

impl ReleaseManifest {
    fn validate(&self) -> Result<(), ManifestError> {
        if self.version.trim().is_empty() {
            return Err(ManifestError::EmptyVersion);
        }
        if self.build_id.trim().is_empty() {
            return Err(ManifestError::EmptyBuildId);
        }
        if self.published_at.trim().is_empty() {
            return Err(ManifestError::EmptyPublishedAt);
        }
        if self.channel_version == 0 || self.min_channel_version == 0 {
            return Err(ManifestError::ChannelWindow {
                channel: self.channel_version,
                min: self.min_channel_version,
            });
        }
        if self.min_channel_version > self.channel_version {
            return Err(ManifestError::ChannelWindow {
                channel: self.channel_version,
                min: self.min_channel_version,
            });
        }
        if self.artifacts.is_empty() {
            return Err(ManifestError::NoArtifacts);
        }
        for (key, artifact) in &self.artifacts {
            validate_artifact_key(key)?;
            validate_artifact(key, artifact)?;
        }
        Ok(())
    }
}

fn signing_input(manifest: &ReleaseManifest) -> Result<Vec<u8>, ManifestError> {
    let canonical = canonical_manifest_bytes(manifest)?;
    let mut input = Vec::with_capacity(MANIFEST_DOMAIN_PREFIX.len() + canonical.len());
    input.extend_from_slice(MANIFEST_DOMAIN_PREFIX);
    input.extend_from_slice(&canonical);
    Ok(input)
}

fn validate_artifact_key(key: &str) -> Result<(), ManifestError> {
    let Some((target_triple, kind)) = key.split_once('/') else {
        return Err(ManifestError::InvalidArtifactKey(key.to_owned()));
    };
    if target_triple.is_empty()
        || kind.is_empty()
        || kind.contains('/')
        || key
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || key.contains("..")
    {
        return Err(ManifestError::InvalidArtifactKey(key.to_owned()));
    }
    Ok(())
}

fn validate_artifact(key: &str, artifact: &ReleaseArtifact) -> Result<(), ManifestError> {
    if artifact.filename.is_empty()
        || artifact.filename.trim() != artifact.filename
        || artifact.filename == "."
        || artifact.filename == ".."
        || artifact.filename.contains(['/', '\\'])
        || artifact.filename.chars().any(char::is_control)
    {
        return Err(ManifestError::InvalidArtifactFilename {
            key: key.to_owned(),
            filename: artifact.filename.clone(),
        });
    }
    if artifact.sha256.len() != 64
        || !artifact
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(ManifestError::InvalidSha256 {
            key: key.to_owned(),
        });
    }
    if artifact.size == 0 {
        return Err(ManifestError::EmptyArtifact {
            key: key.to_owned(),
        });
    }
    Ok(())
}

fn decode_32_byte_key(text: &str) -> Result<[u8; 32], ManifestError> {
    let text = text.trim();
    if let Ok(bytes) = URL_SAFE_NO_PAD.decode(text)
        && let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice())
    {
        return Ok(key);
    }
    decode_hex_32(text).ok_or(ManifestError::SigningKeyEncoding)
}

fn decode_hex_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut bytes = [0_u8; 32];
    for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        bytes[index] = (high << 4) | low;
    }
    Some(bytes)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::{
        MANIFEST_DOMAIN_PREFIX, ManifestError, OFFICIAL_RELEASE_PUBKEY, ReleaseArtifact,
        ReleaseManifest, canonical_manifest_bytes, official_verifying_key, parse_manifest,
        sign_manifest, signing_key_from_text, verify_manifest, verify_official_manifest,
        verifying_key_from_text,
    };

    const TEST_SEED: [u8; 32] = [7_u8; 32];
    const OTHER_SEED: [u8; 32] = [9_u8; 32];

    fn sha256_hex(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    fn manifest() -> ReleaseManifest {
        let mut artifacts = std::collections::BTreeMap::new();
        artifacts.insert(
            "x86_64-unknown-linux-gnu/cli".to_owned(),
            ReleaseArtifact {
                filename: "neha-v2026.12.1-linux-x86_64.tar.gz".to_owned(),
                sha256: "ab".repeat(32),
                size: 31_457_280,
            },
        );
        artifacts.insert(
            "aarch64-apple-darwin/cli".to_owned(),
            ReleaseArtifact {
                filename: "neha-v2026.12.1-darwin-arm64.tar.gz".to_owned(),
                sha256: "cd".repeat(32),
                size: 29_360_128,
            },
        );
        ReleaseManifest {
            version: "2026.12.1".to_owned(),
            build_id: "0aa5fbe46f11".to_owned(),
            channel_version: 28,
            min_channel_version: 27,
            published_at: "2026-12-22T09:00:00Z".to_owned(),
            artifacts,
        }
    }

    fn test_key() -> SigningKey {
        SigningKey::from_bytes(&TEST_SEED)
    }

    type Mutation = Box<dyn Fn(&mut ReleaseManifest)>;

    #[test]
    fn a_signed_manifest_verifies_only_with_the_signing_key() {
        let manifest = manifest();
        let key = test_key();
        let signature = sign_manifest(&manifest, &key).unwrap();
        assert!(verify_manifest(&manifest, &signature, &key.verifying_key()).is_ok());
        // A signature file may carry a trailing newline.
        assert!(
            verify_manifest(&manifest, &format!("{signature}\n"), &key.verifying_key()).is_ok()
        );
        assert!(matches!(
            verify_manifest(
                &manifest,
                &signature,
                &SigningKey::from_bytes(&OTHER_SEED).verifying_key()
            ),
            Err(ManifestError::SignatureMismatch)
        ));
    }

    /// The release pipeline also publishes the installers a browser or a phone
    /// downloads directly. A `.dmg` carries no other checksum, so the signed
    /// manifest is the one place its bytes are verifiable.
    #[test]
    fn installer_artifacts_are_named_and_validated_like_every_other_artifact() {
        let mut manifest = manifest();
        for (key, filename) in [
            ("client/macos-arm64", "Neha-2026.12.1-mac-arm64.dmg"),
            ("client/android", "Neha-2026.12.1-release.apk"),
        ] {
            manifest.artifacts.insert(
                key.to_owned(),
                ReleaseArtifact {
                    filename: filename.to_owned(),
                    sha256: sha256_hex(3),
                    size: 41_943_040,
                },
            );
        }
        let key = signing_key_from_text(&TEST_SEED.map(|byte| format!("{byte:02x}")).concat())
            .expect("a signing key");
        let signature = sign_manifest(&manifest, &key).expect("a signature");
        let parsed = parse_manifest(&canonical_manifest_bytes(&manifest).expect("bytes"))
            .expect("the manifest round trips");
        verify_manifest(&parsed, &signature, &key.verifying_key()).expect("the signature holds");
        for slot in ["client/macos-arm64", "client/android"] {
            assert!(
                parsed.artifacts.contains_key(slot),
                "the manifest must name {slot}"
            );
        }

        // An installer entry is held to the same rules as any other: no path
        // separator in its filename, a lowercase digest, a non-zero size.
        let mut bad = manifest;
        bad.artifacts
            .get_mut("client/macos-arm64")
            .expect("the installer")
            .filename = "../escape.dmg".to_owned();
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::InvalidArtifactFilename { .. })
        ));
        bad.artifacts
            .get_mut("client/macos-arm64")
            .expect("the installer")
            .filename = "Neha-2026.12.1-mac-arm64.dmg".to_owned();
        bad.artifacts
            .get_mut("client/macos-arm64")
            .expect("the installer")
            .sha256 = "AB".repeat(32);
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::InvalidSha256 { .. })
        ));
        bad.artifacts
            .get_mut("client/macos-arm64")
            .expect("the installer")
            .sha256 = sha256_hex(3);
        bad.artifacts
            .get_mut("client/macos-arm64")
            .expect("the installer")
            .size = 0;
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::EmptyArtifact { .. })
        ));
    }

    #[test]
    fn the_canonical_bytes_and_domain_prefix_are_stable() {
        let manifest = manifest();
        let bytes = canonical_manifest_bytes(&manifest).unwrap();
        assert_eq!(
            String::from_utf8(bytes.clone()).unwrap(),
            concat!(
                r#"{"version":"2026.12.1","build_id":"0aa5fbe46f11","channel_version":28,"#,
                r#""min_channel_version":27,"published_at":"2026-12-22T09:00:00Z","#,
                r#""artifacts":{"#,
                r#""aarch64-apple-darwin/cli":{"filename":"neha-v2026.12.1-darwin-arm64.tar.gz","#,
                r#""sha256":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd","size":29360128},"#,
                r#""x86_64-unknown-linux-gnu/cli":{"filename":"neha-v2026.12.1-linux-x86_64.tar.gz","#,
                r#""sha256":"abababababababababababababababababababababababababababababababab","size":31457280}"#,
                r#"}}"#
            )
        );
        assert!(!bytes.starts_with(MANIFEST_DOMAIN_PREFIX));
        let mut input = MANIFEST_DOMAIN_PREFIX.to_vec();
        input.extend_from_slice(&bytes);
        let expected = URL_SAFE_NO_PAD.encode(test_key().sign(&input).to_bytes());
        assert_eq!(sign_manifest(&manifest, &test_key()).unwrap(), expected);
    }

    #[test]
    fn tampering_with_any_manifest_field_breaks_the_signature() {
        let key = test_key();
        let original = manifest();
        let signature = sign_manifest(&original, &key).unwrap();
        let mutations: Vec<Mutation> = vec![
            Box::new(|value| value.version = "2026.12.2".to_owned()),
            Box::new(|value| value.build_id = "ffffffffffff".to_owned()),
            Box::new(|value| value.channel_version = 29),
            Box::new(|value| value.min_channel_version = 26),
            Box::new(|value| value.published_at = "2026-12-23T09:00:00Z".to_owned()),
            Box::new(|value| {
                value
                    .artifacts
                    .get_mut("x86_64-unknown-linux-gnu/cli")
                    .unwrap()
                    .filename = "other.tar.gz".to_owned();
            }),
            Box::new(|value| {
                value
                    .artifacts
                    .get_mut("x86_64-unknown-linux-gnu/cli")
                    .unwrap()
                    .sha256 = sha256_hex(0x01);
            }),
            Box::new(|value| {
                value
                    .artifacts
                    .get_mut("x86_64-unknown-linux-gnu/cli")
                    .unwrap()
                    .size += 1;
            }),
            Box::new(|value| {
                value.artifacts.remove("aarch64-apple-darwin/cli");
            }),
            Box::new(|value| {
                value.artifacts.insert(
                    "aarch64-apple-darwin/cli".to_owned(),
                    ReleaseArtifact {
                        filename: "other.tar.gz".to_owned(),
                        sha256: sha256_hex(0x02),
                        size: 1,
                    },
                );
            }),
        ];
        for mutate in mutations {
            let mut tampered = original.clone();
            mutate(&mut tampered);
            assert!(matches!(
                verify_manifest(&tampered, &signature, &key.verifying_key()),
                Err(ManifestError::SignatureMismatch)
            ));
        }
    }

    #[test]
    fn a_tampered_or_malformed_signature_is_rejected() {
        let key = test_key();
        let manifest = manifest();
        let signature = sign_manifest(&manifest, &key).unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(&signature).unwrap();
        bytes[0] ^= 1;
        let flipped = URL_SAFE_NO_PAD.encode(bytes);
        for bad in [flipped.as_str(), "not-base64!", "AAAA", "", &"A".repeat(85)] {
            assert!(
                verify_manifest(&manifest, bad, &key.verifying_key()).is_err(),
                "{bad:?} must not verify"
            );
        }
    }

    #[test]
    fn unknown_fields_are_rejected_at_both_levels() {
        let manifest = serde_json::to_value(manifest()).unwrap();
        let mut top = manifest.clone();
        top.as_object_mut()
            .unwrap()
            .insert("extra".to_owned(), serde_json::json!(true));
        assert!(matches!(
            parse_manifest(&serde_json::to_vec(&top).unwrap()),
            Err(ManifestError::Json(_))
        ));
        let mut nested = manifest;
        nested["artifacts"]["x86_64-unknown-linux-gnu/cli"]
            .as_object_mut()
            .unwrap()
            .insert("extra".to_owned(), serde_json::json!(true));
        assert!(matches!(
            parse_manifest(&serde_json::to_vec(&nested).unwrap()),
            Err(ManifestError::Json(_))
        ));
    }

    #[test]
    fn malformed_manifests_are_rejected() {
        let valid = manifest();
        assert!(parse_manifest(&canonical_manifest_bytes(&valid).unwrap()).is_ok());

        let invalid_shas = [
            "AB".repeat(32),
            "ab".repeat(31),
            format!("{}g", "a".repeat(63)),
            String::new(),
        ];
        for sha256 in invalid_shas {
            let mut bad = valid.clone();
            bad.artifacts
                .get_mut("x86_64-unknown-linux-gnu/cli")
                .unwrap()
                .sha256 = sha256.clone();
            assert!(
                matches!(
                    canonical_manifest_bytes(&bad),
                    Err(ManifestError::InvalidSha256 { .. })
                ),
                "{sha256:?} must be rejected"
            );
        }

        let mut bad = valid.clone();
        bad.artifacts.clear();
        assert_eq!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::NoArtifacts)
        );

        let mut bad = valid.clone();
        bad.version = " ".to_owned();
        assert_eq!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::EmptyVersion)
        );

        let mut bad = valid.clone();
        bad.build_id = String::new();
        assert_eq!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::EmptyBuildId)
        );

        let mut bad = valid.clone();
        bad.min_channel_version = bad.channel_version + 1;
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::ChannelWindow { .. })
        ));

        let mut bad = valid.clone();
        bad.artifacts.insert(
            "x86_64-unknown-linux-gnu".to_owned(),
            ReleaseArtifact {
                filename: "ok.tar.gz".to_owned(),
                sha256: "ab".repeat(32),
                size: 1,
            },
        );
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::InvalidArtifactKey(_))
        ));

        let mut bad = valid.clone();
        bad.artifacts
            .get_mut("x86_64-unknown-linux-gnu/cli")
            .unwrap()
            .filename = "../escape.tar.gz".to_owned();
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::InvalidArtifactFilename { .. })
        ));

        let mut bad = valid;
        bad.artifacts
            .get_mut("x86_64-unknown-linux-gnu/cli")
            .unwrap()
            .size = 0;
        assert!(matches!(
            canonical_manifest_bytes(&bad),
            Err(ManifestError::EmptyArtifact { .. })
        ));
    }

    #[test]
    fn keys_decode_from_base64url_or_hex() {
        let key = test_key();
        let seed_b64 = URL_SAFE_NO_PAD.encode(TEST_SEED);
        let seed_hex = TEST_SEED
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(
            signing_key_from_text(&seed_b64).unwrap().to_bytes(),
            key.to_bytes()
        );
        assert_eq!(
            signing_key_from_text(&seed_hex).unwrap().to_bytes(),
            key.to_bytes()
        );
        assert_eq!(
            signing_key_from_text(&format!(" {seed_hex}\n"))
                .unwrap()
                .to_bytes(),
            key.to_bytes()
        );
        for bad in ["", "abc", &"0".repeat(63), &"zz".repeat(32)] {
            assert!(
                matches!(
                    signing_key_from_text(bad),
                    Err(ManifestError::SigningKeyEncoding)
                ),
                "{bad:?}"
            );
        }

        let public_b64 = URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes());
        assert_eq!(
            verifying_key_from_text(&public_b64).unwrap().to_bytes(),
            key.verifying_key().to_bytes()
        );
    }

    #[test]
    fn the_official_key_is_configured_and_rejects_test_signatures() {
        let official = official_verifying_key().expect("the official release key is provisioned");
        assert_eq!(official.to_bytes(), OFFICIAL_RELEASE_PUBKEY);
        assert_ne!(OFFICIAL_RELEASE_PUBKEY, [0_u8; 32]);
        let manifest = manifest();
        let signature = sign_manifest(&manifest, &test_key()).unwrap();
        assert!(
            matches!(
                verify_official_manifest(&manifest, &signature),
                Err(ManifestError::SignatureMismatch)
            ),
            "a test signature must never verify as an official release"
        );
    }

    #[test]
    fn trusted_space_build_serializes_canonically_and_decodes_legacy_self_binary() {
        use super::UpdateSourceKind;
        assert_eq!(
            serde_json::to_string(&UpdateSourceKind::TrustedSpaceBuild).unwrap(),
            "\"trusted_space_build\""
        );
        assert_eq!(
            serde_json::from_str::<UpdateSourceKind>("\"trusted_space_build\"").unwrap(),
            UpdateSourceKind::TrustedSpaceBuild
        );
        assert_eq!(
            serde_json::from_str::<UpdateSourceKind>("\"self_binary\"").unwrap(),
            UpdateSourceKind::TrustedSpaceBuild
        );
    }
}
