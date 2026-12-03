//! Space address rules: the subdomain prefix a Space keeps for life.

use rand::RngExt as _;

/// Words a Space may not take, because the deployment uses them or a person
/// would read them as the product rather than one Space.
const RESERVED: [&str; 36] = [
    "www",
    "app",
    "api",
    "auth",
    "hub",
    "admin",
    "login",
    "logout",
    "signup",
    "oauth",
    "oidc",
    "ws",
    "cdn",
    "static",
    "assets",
    "spaces",
    "space",
    "neha",
    "help",
    "support",
    "status",
    "security",
    "privacy",
    "terms",
    "billing",
    "docs",
    "blog",
    "mail",
    "dev",
    "test",
    "staging",
    "prod",
    "internal",
    "localhost",
    "root",
    "account",
];

/// The shortest address.
const MIN: usize = 3;
/// The longest address.
const MAX: usize = 48;

/// Checks one address and returns it when it is usable.
pub fn validate(address: &str) -> Result<String, String> {
    let address = address.trim().to_ascii_lowercase();
    if address.len() < MIN || address.len() > MAX {
        return Err(format!("a Space address is {MIN} to {MAX} characters"));
    }
    let bytes = address.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err("a Space address starts with a letter or a digit".to_owned());
    }
    if !bytes[bytes.len() - 1].is_ascii_lowercase() && !bytes[bytes.len() - 1].is_ascii_digit() {
        return Err("a Space address ends with a letter or a digit".to_owned());
    }
    if bytes
        .iter()
        .any(|byte| !byte.is_ascii_lowercase() && !byte.is_ascii_digit() && *byte != b'-')
    {
        return Err("a Space address uses lowercase letters, digits, and hyphens".to_owned());
    }
    if address.contains("--") {
        return Err("a Space address has no two hyphens in a row".to_owned());
    }
    if RESERVED.contains(&address.as_str()) {
        return Err("that address is reserved".to_owned());
    }

    Ok(address)
}

/// Suggests an address for a Space name.
///
/// An ASCII name becomes a readable prefix when that prefix is free; any other
/// name, and a taken one, gets a short readable random suffix the creator may
/// replace.
#[must_use]
pub fn suggest(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut base = String::with_capacity(name.len());
    let mut last_dash = true;
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            base.push(character.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            base.push('-');
            last_dash = true;
        }
    }
    while base.ends_with('-') {
        base.pop();
    }
    if base.len() > MAX - 5 {
        base.truncate(MAX - 5);
        while base.ends_with('-') {
            base.pop();
        }
    }
    if validate(&base).is_ok() && !taken(&base) {
        return base;
    }

    let stem = if base.len() >= MIN {
        base
    } else {
        "space".to_owned()
    };
    for _ in 0..32 {
        let candidate = format!("{stem}-{}", suffix());
        if validate(&candidate).is_ok() && !taken(&candidate) {
            return candidate;
        }
    }
    format!("space-{}", suffix())
}

/// Four lowercase letters or digits.
fn suffix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    (0..4)
        .map(|_| char::from(ALPHABET[rng.random_range(0..ALPHABET.len())]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{suggest, validate};

    #[test]
    fn addresses_follow_the_prefix_rule() {
        assert_eq!(validate("Work"), Ok("work".to_owned()));
        assert_eq!(validate("team-2"), Ok("team-2".to_owned()));
        assert!(validate("ab").is_err());
        assert!(validate("-work").is_err());
        assert!(validate("work-").is_err());
        assert!(validate("work--two").is_err());
        assert!(validate("work space").is_err());
        assert!(validate("api").is_err());
    }

    #[test]
    fn suggestions_are_readable_and_free() {
        assert_eq!(suggest("Work", |_| false), "work");
        let generated = suggest("工作", |_| false);
        assert!(generated.starts_with("space-"), "{generated}");
        assert!(validate(&generated).is_ok());
        let taken = suggest("work", |candidate| candidate == "work");
        assert!(taken.starts_with("work-"), "{taken}");
        assert!(validate(&taken).is_ok());
    }
}
