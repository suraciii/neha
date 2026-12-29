//! The compute pool name contract shared by the Control Plane, Space runtime,
//! and Gateway.
//!
//! A pool name matches `[a-z0-9][a-z0-9-]{0,31}`: 1 through 32 ASCII bytes,
//! starting with a lowercase letter or digit and continuing with lowercase
//! letters, digits, or hyphens. Pool names are internal routing vocabulary and
//! never reach client-visible wire types.
//!
//! The deployment audit script mirrors this rule in Python because it cannot
//! import Rust; keep the two definitions in step when the rule changes.

/// The compute pool every Space belongs to unless assigned another.
pub const DEFAULT_COMPUTE_POOL: &str = "default";

/// The longest valid compute pool name, in ASCII bytes.
pub const COMPUTE_POOL_MAX_LEN: usize = 32;

/// Returns the default compute pool name.
#[must_use]
pub fn default_compute_pool() -> String {
    DEFAULT_COMPUTE_POOL.to_owned()
}

/// Returns whether `value` is a valid compute pool name.
#[must_use]
pub fn valid_compute_pool(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > COMPUTE_POOL_MAX_LEN {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// Parses `NEHA_COMPUTE_POOL`; an unset or empty value names the default pool.
///
/// The caller reads the environment variable and passes its value, so this
/// module stays pure.
pub fn parse_compute_pool_env(
    value: Option<&std::ffi::OsStr>,
) -> Result<String, crate::config::ConfigError> {
    let Some(value) = value else {
        return Ok(DEFAULT_COMPUTE_POOL.to_owned());
    };
    let value = value.to_str().ok_or_else(|| {
        crate::config::ConfigError::Invalid("NEHA_COMPUTE_POOL is not UTF-8".to_owned())
    })?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_COMPUTE_POOL.to_owned());
    }
    if !valid_compute_pool(trimmed) {
        return Err(crate::config::ConfigError::Invalid(
            "NEHA_COMPUTE_POOL must match [a-z0-9][a-z0-9-]{0,31}".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{
        COMPUTE_POOL_MAX_LEN, DEFAULT_COMPUTE_POOL, parse_compute_pool_env, valid_compute_pool,
    };

    #[test]
    fn pool_names_accept_the_documented_shape_and_its_boundaries() {
        for valid in [
            DEFAULT_COMPUTE_POOL,
            "a",
            "0",
            "pool-1",
            "a-",
            "a--b",
            "0-9",
            &"a".repeat(COMPUTE_POOL_MAX_LEN),
        ] {
            assert!(valid_compute_pool(valid), "{valid:?}");
        }
        for invalid in [
            "",
            "A",
            "Pool",
            "_",
            "a_b",
            "a.b",
            "a/b",
            "-a",
            " a",
            "a ",
            "a\n",
            "a\t",
            "é",
            "pool-é",
            "\0",
            "a\u{7f}",
            &"a".repeat(COMPUTE_POOL_MAX_LEN + 1),
        ] {
            assert!(!valid_compute_pool(invalid), "{invalid:?}");
        }
        // Boundary lengths are byte lengths, not character counts.
        assert!(valid_compute_pool(&"0".repeat(COMPUTE_POOL_MAX_LEN)));
        assert!(!valid_compute_pool(&"0".repeat(COMPUTE_POOL_MAX_LEN + 1)));
    }

    #[test]
    fn env_parsing_uses_the_default_for_unset_or_blank_values() {
        use std::ffi::OsStr;

        assert_eq!(
            parse_compute_pool_env(None).unwrap(),
            DEFAULT_COMPUTE_POOL.to_owned()
        );
        assert_eq!(
            parse_compute_pool_env(Some(OsStr::new(""))).unwrap(),
            DEFAULT_COMPUTE_POOL.to_owned()
        );
        assert_eq!(
            parse_compute_pool_env(Some(OsStr::new(" pool-1 "))).unwrap(),
            "pool-1"
        );
        assert!(parse_compute_pool_env(Some(OsStr::new("Bad"))).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;

            assert!(parse_compute_pool_env(Some(OsStr::from_bytes(b"pool-\xff"))).is_err());
        }
    }
}
