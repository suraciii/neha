//! Entity identifiers.
//!
//! An identifier is a UUID version 7 written as a lowercase hyphenated string.
//! The values a generator creates sort by their millisecond time prefix.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

/// An entity identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(Uuid);

impl Id {
    /// Creates an identifier from the current time and random bits.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Creates a stable UUID version 7 from the parts of one idempotent send.
    #[must_use]
    pub fn from_deterministic(at_ms: u64, parts: &[&[u8]]) -> Self {
        let mut hash = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128;
        for part in parts {
            for byte in *part {
                hash ^= u128::from(*byte);
                hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
        }
        let value = (u128::from(at_ms & 0xffff_ffff_ffff) << 80)
            | (7_u128 << 76)
            | ((hash & 0xfff) << 64)
            | (2_u128 << 62)
            | (hash & ((1_u128 << 62) - 1));
        Self(Uuid::from_u128(value))
    }

    /// Returns the Unix millisecond prefix of this UUID version 7.
    #[must_use]
    pub const fn timestamp_ms(&self) -> u64 {
        (self.0.as_u128() >> 80) as u64
    }

    /// Wraps a UUID version 7.
    #[must_use]
    pub fn from_uuid(value: Uuid) -> Option<Self> {
        (value.get_version_num() == 7).then_some(Self(value))
    }

    /// Returns the wrapped UUID.
    #[must_use]
    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl Default for Id {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Id {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for Id {
    type Err = IdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let value = Uuid::parse_str(text).map_err(IdError::InvalidUuid)?;
        if text != value.hyphenated().to_string() {
            return Err(IdError::NotCanonical);
        }

        Self::from_uuid(value).ok_or(IdError::NotVersion7)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;

        text.parse().map_err(serde::de::Error::custom)
    }
}

/// Text that is not a canonical UUID version 7.
#[derive(Debug, thiserror::Error)]
pub enum IdError {
    /// The text is not a UUID.
    #[error("identifier is not a UUID: {0}")]
    InvalidUuid(#[from] uuid::Error),
    /// The text is not lowercase and hyphenated.
    #[error("identifier is not in lowercase hyphenated form")]
    NotCanonical,
    /// The UUID is not version 7.
    #[error("identifier is not a UUID version 7")]
    NotVersion7,
}

#[cfg(test)]
mod tests {
    use super::Id;
    use uuid::Uuid;

    const GOLDEN: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

    #[test]
    fn new_generates_version_7() {
        assert_eq!(Id::new().as_uuid().get_version_num(), 7);
    }

    #[test]
    fn a_deterministic_id_is_stable_and_version_7() {
        let first = Id::from_deterministic(1_700_000_000_123, &[b"run", b"target", b"text"]);
        let again = Id::from_deterministic(1_700_000_000_123, &[b"run", b"target", b"text"]);
        let other = Id::from_deterministic(1_700_000_000_123, &[b"run", b"target", b"other"]);
        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_eq!(first.as_uuid().get_version_num(), 7);
        assert_eq!(first.timestamp_ms(), 1_700_000_000_123);
        assert_eq!(first.to_string().parse::<Id>().unwrap(), first);
    }

    #[test]
    fn text_is_the_golden_lowercase_hyphenated_form() {
        let id: Id = GOLDEN.parse().expect("golden id parses");

        assert_eq!(id.to_string(), GOLDEN);
        assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{GOLDEN}\""));
        assert_eq!(
            serde_json::from_str::<Id>(&format!("\"{GOLDEN}\"")).unwrap(),
            id
        );
    }

    #[test]
    fn a_version_4_uuid_is_rejected() {
        assert!(
            Id::from_uuid(Uuid::parse_str("01890a5d-ac96-474b-bcce-b302099a8057").unwrap())
                .is_none()
        );
        assert!(
            "01890a5d-ac96-474b-bcce-b302099a8057"
                .parse::<Id>()
                .is_err()
        );
    }

    #[test]
    fn non_canonical_text_is_rejected() {
        assert!(
            "01890A5D-AC96-774B-BCCE-B302099A8057"
                .parse::<Id>()
                .is_err()
        );
        assert!(
            "{01890a5d-ac96-774b-bcce-b302099a8057}"
                .parse::<Id>()
                .is_err()
        );
        assert!(
            "urn:uuid:01890a5d-ac96-774b-bcce-b302099a8057"
                .parse::<Id>()
                .is_err()
        );
        assert!("not-an-id".parse::<Id>().is_err());
    }
}
