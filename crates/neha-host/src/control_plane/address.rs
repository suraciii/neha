//! Space address rules: the subdomain prefix a Space keeps for life.

use neha::cluster::{SPACE_ADDRESS_MAX as MAX, SPACE_ADDRESS_MIN as MIN};
use rand::RngExt as _;

/// Checks one address and returns it when it is usable.
pub fn validate(address: &str) -> Result<String, String> {
    neha::cluster::validate_space_address(address)
}

/// Normalizes an arbitrary label into a lowercase ASCII subdomain stem.
fn ascii_slug(raw: &str) -> String {
    let mut base = String::with_capacity(raw.len());
    let mut last_dash = true;
    for character in raw.chars() {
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
    base
}

/// Picks a free address starting from one normalized stem, or `None` when the
/// stem is too short to form a readable prefix.
fn suggest_from_stem(stem: &str, taken: &impl Fn(&str) -> bool) -> Option<String> {
    if stem.len() < MIN {
        return None;
    }
    if validate(stem).is_ok() && !taken(stem) {
        return Some(stem.to_owned());
    }
    for _ in 0..32 {
        let candidate = format!("{stem}-{}", suffix());
        if validate(&candidate).is_ok() && !taken(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Suggests an address for a Space name.
///
/// An ASCII name becomes a readable prefix when that prefix is free; any other
/// name, and a taken one, gets a short readable random suffix the creator may
/// replace.
#[must_use]
pub fn suggest(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = ascii_slug(name);
    if let Some(candidate) = suggest_from_stem(&base, &taken) {
        return candidate;
    }
    fallback_address(&taken)
}

/// Suggests an initial Space address for a signed-in Account.
///
/// Prefers a readable ASCII stem from `display_name`; when the display name has
/// no usable ASCII prefix (for example a CJK name), falls back to the local
/// part of `email` (before `@` and any `+tag`) before using a neutral random
/// `space-<suffix>` address.
#[must_use]
pub fn suggest_for_account(
    display_name: &str,
    email: Option<&str>,
    taken: impl Fn(&str) -> bool,
) -> String {
    let name_stem = ascii_slug(display_name);
    if let Some(candidate) = suggest_from_stem(&name_stem, &taken) {
        return candidate;
    }
    if let Some(local_part) = email
        .and_then(|value| value.trim().split('@').next())
        .and_then(|local| local.split('+').next())
    {
        let email_stem = ascii_slug(local_part);
        if let Some(candidate) = suggest_from_stem(&email_stem, &taken) {
            return candidate;
        }
    }
    fallback_address(&taken)
}

fn fallback_address(taken: &impl Fn(&str) -> bool) -> String {
    for _ in 0..32 {
        let candidate = format!("space-{}", suffix());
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
    use super::{suggest, suggest_for_account, validate};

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

    #[test]
    fn account_suggestions_prefer_display_name_then_email_local_part() {
        assert_eq!(
            suggest_for_account("Alice Chen", Some("alice@example.com"), |_| false),
            "alice-chen"
        );
        // CJK display name falls back cleanly to the email local part (stripping +tag).
        assert_eq!(
            suggest_for_account("张明", Some("zhang.ming+neha@example.com"), |_| false),
            "zhang-ming"
        );
        // Reserved or taken stems receive a short readable suffix rather than failing.
        let taken = suggest_for_account("张明", Some("api@example.com"), |_| false);
        assert!(taken.starts_with("api-"), "{taken}");
        assert!(validate(&taken).is_ok());
        let conflict = suggest_for_account("Alice", Some("alice@example.com"), |c| c == "alice");
        assert!(conflict.starts_with("alice-"), "{conflict}");
        assert!(validate(&conflict).is_ok());
        // Without any usable ASCII stem, fall back to a neutral space-xxxx prefix.
        let neutral = suggest_for_account("张明", Some("a@example.com"), |_| false);
        assert!(neutral.starts_with("space-"), "{neutral}");
        assert!(validate(&neutral).is_ok());
    }
}
