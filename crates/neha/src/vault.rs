//! Vault entries.
//!
//! A Vault entry is a credential a User keeps in the Space: its kind, the name a
//! tool names, a label and a hint the User reads, the Bots that may use it, and a
//! value that lives only in the Space's encrypted store. The record carries the
//! entry's metadata as `neha.vault.*` events; this module owns the vocabulary
//! those events, the command surface, and the loop share, and it owns every rule
//! that decides what an entry may hold.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;

/// The largest `name` a Vault entry carries, in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 64;
/// The largest `label` a Vault entry carries, in UTF-8 bytes.
pub const MAX_LABEL_BYTES: usize = 80;
/// The largest `hint` or credential request `purpose`, in UTF-8 bytes.
pub const MAX_HINT_BYTES: usize = 200;
/// The largest value one Vault entry holds, in UTF-8 bytes.
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
/// The largest number of Vault entries one User may hold.
pub const MAX_ENTRIES: usize = 1000;
/// The shortest value whose encoded forms are scrubbed from recorded results.
pub const MIN_SCRUB_BYTES: usize = 6;
/// The most Bots one entry may name when it is not open to all of them.
const MAX_CHOSEN_BOTS: usize = 64;

/// What a Vault entry is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultKind {
    /// A key for an API or a service.
    Key,
    /// A login for a site.
    Login,
    /// A card.
    Card,
    /// Someone's contact details.
    Contact,
    /// A secret a Computer action may receive through its environment.
    Secret,
}

impl VaultKind {
    /// Every kind, in the order the Vault presents them.
    pub const ALL: [Self; 5] = [
        Self::Key,
        Self::Login,
        Self::Card,
        Self::Contact,
        Self::Secret,
    ];

    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Login => "login",
            Self::Card => "card",
            Self::Contact => "contact",
            Self::Secret => "secret",
        }
    }

    /// Returns whether this build can store an entry of this kind and deliver it
    /// to a Bot's actions.
    ///
    /// Only a secret has an exit in this build: its value enters a Computer
    /// action's environment. The other kinds wait for the exits their specs
    /// describe.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Secret)
    }
}

impl FromStr for VaultKind {
    type Err = UnknownVaultKind;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "key" => Ok(Self::Key),
            "login" => Ok(Self::Login),
            "card" => Ok(Self::Card),
            "contact" => Ok(Self::Contact),
            "secret" => Ok(Self::Secret),
            _ => Err(UnknownVaultKind(text.to_owned())),
        }
    }
}

impl std::fmt::Display for VaultKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A Vault kind this version does not know.
#[derive(Debug, thiserror::Error)]
#[error("unknown Vault kind: {0}")]
pub struct UnknownVaultKind(pub String);

/// Who may use a Vault entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultBots {
    /// Every Bot its owner may use.
    All,
    /// Only the Bots it lists.
    Chosen(Vec<Id>),
}

impl VaultBots {
    /// Returns whether the entry may be used by this Bot.
    #[must_use]
    pub fn allows(&self, bot: Id) -> bool {
        match self {
            Self::All => true,
            Self::Chosen(bots) => bots.contains(&bot),
        }
    }
}

/// A Vault entry or credential request that something does not fit.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    /// The name is empty, too long, or outside the alphabet a name uses.
    #[error(
        "a Vault entry name uses 1 to 64 lower-case letters, digits, and dashes, \
         starting and ending with a letter or digit"
    )]
    Name,
    /// The label is empty, too long, or carries a control character.
    #[error("a Vault entry label is 1 to 80 bytes of text without control characters")]
    Label,
    /// The hint or purpose is empty, too long, or carries a control character.
    #[error("a Vault hint or purpose is 1 to 200 bytes of text without control characters")]
    Hint,
    /// The value is empty, too long, or carries a control character.
    #[error("a Vault value is 1 to 16384 bytes of text without control characters")]
    Value,
    /// The Bot list is empty, too long, or repeats a Bot.
    #[error("a Vault entry names 1 to 64 different Bots")]
    Bots,
    /// The name derives a variable the environment reserves.
    #[error("a Vault entry name may not derive the reserved variable {0}")]
    Variable(String),
    /// The kind has no exit in this build.
    #[error("a Vault entry of kind {0} is not available in this build")]
    Unavailable(VaultKind),
}

/// Checks a Vault entry's name.
///
/// A name is 1 to 64 bytes: lower-case ASCII letters, digits, and dashes, and it
/// starts and ends with a letter or a digit. A secret's name also derives the
/// shell variable its value arrives in, so the name is what the Model reads back
/// and what a User's tools refer to.
pub fn check_name(name: &str) -> Result<(), VaultError> {
    let bytes = name.as_bytes();
    let ends_with_letter_or_digit = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let valid = bytes.len() <= MAX_NAME_BYTES
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        && bytes.first().is_some_and(ends_with_letter_or_digit)
        && bytes.last().is_some_and(ends_with_letter_or_digit);

    if valid { Ok(()) } else { Err(VaultError::Name) }
}

/// Checks a Vault entry's label, the text the User reads for it.
pub fn check_label(label: &str) -> Result<(), VaultError> {
    let valid = !label.trim().is_empty()
        && label.len() <= MAX_LABEL_BYTES
        && !label.chars().any(char::is_control);

    if valid {
        Ok(())
    } else {
        Err(VaultError::Label)
    }
}

/// Checks a Vault entry's hint, or a credential request's purpose.
///
/// The hint tells a Bot when to use the entry; the card shows the purpose to the
/// User. One rule keeps both short and printable.
pub fn check_hint(hint: &str) -> Result<(), VaultError> {
    let valid = !hint.trim().is_empty()
        && hint.len() <= MAX_HINT_BYTES
        && !hint.chars().any(char::is_control);

    if valid { Ok(()) } else { Err(VaultError::Hint) }
}

/// Checks a Vault entry's value.
///
/// A value is a single line of 1 to 16 KiB: a secret that needs a line break or a
/// control character belongs in another kind of entry.
pub fn check_value(value: &str) -> Result<(), VaultError> {
    let valid =
        !value.is_empty() && value.len() <= MAX_VALUE_BYTES && !value.chars().any(char::is_control);

    if valid {
        Ok(())
    } else {
        Err(VaultError::Value)
    }
}

/// Checks that this build can store an entry of a kind and deliver it.
pub fn check_kind_usable(kind: VaultKind) -> Result<(), VaultError> {
    if kind.is_usable() {
        Ok(())
    } else {
        Err(VaultError::Unavailable(kind))
    }
}

/// Checks who may use a Vault entry.
///
/// `All` is always valid; a chosen list names 1 to 64 different Bots.
pub fn check_bots(bots: &VaultBots) -> Result<(), VaultError> {
    let VaultBots::Chosen(chosen) = bots else {
        return Ok(());
    };
    if chosen.is_empty() || chosen.len() > MAX_CHOSEN_BOTS {
        return Err(VaultError::Bots);
    }
    let mut seen = std::collections::HashSet::new();
    if !chosen.iter().all(|bot| seen.insert(bot)) {
        return Err(VaultError::Bots);
    }

    Ok(())
}

/// Returns the shell variable a secret entry's value arrives in.
///
/// The name is upper-cased and its dashes become underscores, so `site-api-key`
/// arrives as `SITE_API_KEY`. A name that derives a variable the environment
/// reserves is refused: a secret may not shadow `PATH` or a loader's variables.
pub fn secret_variable(name: &str) -> Result<String, VaultError> {
    let variable = name.to_ascii_uppercase().replace('-', "_");
    if is_reserved_variable(&variable) {
        return Err(VaultError::Variable(variable));
    }

    Ok(variable)
}

/// Returns whether an environment variable name is reserved.
///
/// An entry's value may not arrive under a variable a process or a shell plugin
/// already reads, because replacing it would change the action's behaviour
/// instead of delivering a credential.
#[must_use]
pub fn is_reserved_variable(name: &str) -> bool {
    matches!(name, "PATH" | "HOME" | "TMPDIR" | "USER" | "SHELL")
        || [
            "LD_",
            "DYLD_",
            "GIT_CONFIG_",
            "NPM_CONFIG_",
            "NEHA_",
            "PLUGIN_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_HINT_BYTES, MAX_LABEL_BYTES, MAX_NAME_BYTES, MAX_VALUE_BYTES, VaultBots, VaultError,
        VaultKind, check_bots, check_hint, check_kind_usable, check_label, check_name, check_value,
        is_reserved_variable, secret_variable,
    };
    use crate::id::Id;
    use std::str::FromStr;

    #[test]
    fn vault_kinds_round_trip_on_the_wire() {
        for (kind, wire) in [
            (VaultKind::Key, "key"),
            (VaultKind::Login, "login"),
            (VaultKind::Card, "card"),
            (VaultKind::Contact, "contact"),
            (VaultKind::Secret, "secret"),
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), serde_json::json!(wire));
            assert_eq!(VaultKind::from_str(wire).unwrap(), kind);
            assert_eq!(kind.as_str(), wire);
        }
        assert_eq!(VaultKind::ALL.len(), 5);
        assert!(VaultKind::from_str("password").is_err());
    }

    #[test]
    fn only_a_secret_is_usable() {
        for kind in VaultKind::ALL {
            assert_eq!(kind.is_usable(), kind == VaultKind::Secret);
            assert_eq!(check_kind_usable(kind).is_ok(), kind.is_usable());
        }
        assert!(matches!(
            check_kind_usable(VaultKind::Login),
            Err(VaultError::Unavailable(VaultKind::Login))
        ));
    }

    #[test]
    fn a_name_uses_lower_case_letters_digits_and_dashes() {
        for name in [
            "a",
            "1",
            "a1",
            "site-api-key",
            "api-2",
            &"a".repeat(MAX_NAME_BYTES),
        ] {
            assert_eq!(check_name(name), Ok(()), "{name}");
        }
        for name in [
            "",
            "-a",
            "a-",
            "A",
            "api_key",
            "api key",
            "api.key",
            "é",
            "a\nb",
            &"a".repeat(MAX_NAME_BYTES + 1),
        ] {
            assert_eq!(check_name(name), Err(VaultError::Name), "{name}");
        }
    }

    #[test]
    fn a_label_and_a_hint_are_short_printable_text() {
        for label in ["a", "Deploy key", &"a".repeat(MAX_LABEL_BYTES)] {
            assert_eq!(check_label(label), Ok(()), "{label}");
        }
        for label in ["", "   ", "two\nlines", &"a".repeat(MAX_LABEL_BYTES + 1)] {
            assert_eq!(check_label(label), Err(VaultError::Label), "{label}");
        }

        for hint in ["a", "Use it for deploys", &"a".repeat(MAX_HINT_BYTES)] {
            assert_eq!(check_hint(hint), Ok(()), "{hint}");
        }
        for hint in ["", " \t ", "two\nlines", &"a".repeat(MAX_HINT_BYTES + 1)] {
            assert_eq!(check_hint(hint), Err(VaultError::Hint), "{hint}");
        }
    }

    #[test]
    fn a_value_is_one_line_of_bounded_bytes() {
        for value in ["x", "a-long-api-key-4f2c", &"a".repeat(MAX_VALUE_BYTES)] {
            assert_eq!(check_value(value), Ok(()), "{value}");
        }
        for value in [
            "",
            "two\nlines",
            "tab\there",
            "nul\0here",
            &"a".repeat(MAX_VALUE_BYTES + 1),
        ] {
            assert_eq!(check_value(value), Err(VaultError::Value), "{value}");
        }
    }

    #[test]
    fn a_bot_list_is_all_or_one_to_sixty_four_different_bots() {
        let first = Id::new();
        let second = Id::new();
        let bots: Vec<Id> = (0..64).map(|_| Id::new()).collect();

        assert_eq!(check_bots(&VaultBots::All), Ok(()));
        assert_eq!(check_bots(&VaultBots::Chosen(vec![first])), Ok(()));
        assert_eq!(check_bots(&VaultBots::Chosen(bots)), Ok(()));
        assert_eq!(
            check_bots(&VaultBots::Chosen(Vec::new())),
            Err(VaultError::Bots)
        );
        assert_eq!(
            check_bots(&VaultBots::Chosen(vec![first, first])),
            Err(VaultError::Bots)
        );
        assert_eq!(
            check_bots(&VaultBots::Chosen((0..65).map(|_| Id::new()).collect())),
            Err(VaultError::Bots)
        );

        assert!(VaultBots::All.allows(first));
        assert!(VaultBots::Chosen(vec![first, second]).allows(second));
        assert!(!VaultBots::Chosen(vec![first]).allows(second));
    }

    #[test]
    fn a_secret_variable_is_the_upper_case_name() {
        assert_eq!(secret_variable("site-api-key").unwrap(), "SITE_API_KEY");
        assert_eq!(secret_variable("webhook").unwrap(), "WEBHOOK");
        assert_eq!(secret_variable("a1").unwrap(), "A1");
    }

    #[test]
    fn a_reserved_variable_is_refused() {
        for name in ["PATH", "HOME", "TMPDIR", "USER", "SHELL"] {
            assert!(is_reserved_variable(name), "{name}");
            let entry = name.to_ascii_lowercase();
            assert!(matches!(
                secret_variable(&entry),
                Err(VaultError::Variable(_))
            ));
        }
        for prefix in [
            "LD_",
            "DYLD_",
            "GIT_CONFIG_",
            "NPM_CONFIG_",
            "NEHA_",
            "PLUGIN_",
        ] {
            let variable = format!("{prefix}TOKEN");
            assert!(is_reserved_variable(&variable), "{variable}");
            let entry = variable.to_ascii_lowercase().replace('_', "-");
            assert!(matches!(
                secret_variable(&entry),
                Err(VaultError::Variable(_))
            ));
        }
        for variable in ["PATHWAY", "LDAP", "PLUGIN", "NEHAS", "SITE_API_KEY"] {
            assert!(!is_reserved_variable(variable), "{variable}");
        }
    }
}
