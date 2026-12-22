//! Bot template link event data, wire vocabulary, and validation.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::file::is_sha256;
use crate::id::Id;
use crate::record::EventDataError;

/// A Bot template link event does not fit the bounds a Space accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BotTemplateLinkError {
    /// A template-link token hash is not a lowercase hex SHA-256.
    #[error("a Bot template link's token hash must be 64 lowercase hexadecimal digits")]
    Token,
}

impl From<BotTemplateLinkError> for EventDataError {
    fn from(error: BotTemplateLinkError) -> Self {
        Self::Data(error.to_string())
    }
}

/// The data of `neha.bot.template_link_published`.
///
/// The record keeps only the digest of the secret token the link carries, so
/// the event stream never holds a usable link.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateLinkPublished {
    /// The Bot whose template link is published.
    pub bot: Id,
    /// The lowercase hex SHA-256 of the token the link carries.
    pub token_hash: String,
}

impl BotTemplateLinkPublished {
    /// Checks the token digest a published link carries.
    pub fn validate(&self) -> Result<(), BotTemplateLinkError> {
        check_template_link_token(&self.token_hash)
    }
}

/// The data of `neha.bot.template_link_revoked`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateLinkRevoked {
    /// The Bot whose template link is revoked.
    pub bot: Id,
}

impl BotTemplateLinkRevoked {
    /// Checks the payload a revoked link carries.
    pub fn validate(&self) -> Result<(), BotTemplateLinkError> {
        Ok(())
    }
}

/// Checks that a template-link token digest is a lowercase hex SHA-256.
fn check_template_link_token(token_hash: &str) -> Result<(), BotTemplateLinkError> {
    if is_sha256(token_hash) {
        Ok(())
    } else {
        Err(BotTemplateLinkError::Token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventClass;
    use crate::record::{EventData, EventKind};

    #[test]
    fn a_template_link_event_carries_a_lowercase_token_digest() {
        let bot = Id::new();
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for token_hash in [
            digest.to_owned(),
            digest.to_ascii_uppercase(),
            digest[..63].to_owned(),
            format!("{digest}0"),
            "g".repeat(64),
        ] {
            let published = BotTemplateLinkPublished {
                bot,
                token_hash: token_hash.clone(),
            };
            let result = published.validate();
            let valid = token_hash == digest;
            assert_eq!(result.is_ok(), valid, "{token_hash}");
            if !valid {
                assert_eq!(
                    EventDataError::from(BotTemplateLinkError::Token).to_string(),
                    "event data does not match its kind: a Bot template link's token hash must be 64 lowercase hexadecimal digits"
                );
            }
        }

        let value = serde_json::json!({"bot": bot, "token_hash": digest});
        assert_eq!(
            EventKind::BotTemplateLinkPublished.decode(&value).unwrap(),
            EventData::BotTemplateLinkPublished(BotTemplateLinkPublished {
                bot,
                token_hash: digest.to_owned(),
            })
        );
        assert_eq!(
            EventKind::BotTemplateLinkRevoked
                .decode(&serde_json::json!({"bot": bot}))
                .unwrap(),
            EventData::BotTemplateLinkRevoked(BotTemplateLinkRevoked { bot })
        );
        assert_eq!(
            EventKind::BotTemplateLinkPublished.as_str(),
            "neha.bot.template_link_published"
        );
        assert_eq!(
            EventKind::BotTemplateLinkRevoked.as_str(),
            "neha.bot.template_link_revoked"
        );
        for kind in [
            EventKind::BotTemplateLinkPublished,
            EventKind::BotTemplateLinkRevoked,
        ] {
            assert_eq!(
                kind.class(),
                EventClass::Authority,
                "a reader that does not know a template link must stop"
            );
            assert!(
                EventKind::ALL.contains(&kind),
                "the template link kinds belong to the catalog"
            );
        }
    }

    #[test]
    fn a_template_link_event_refuses_unknown_fields() {
        let bot = Id::new();
        for (kind, mut value) in [
            (
                EventKind::BotTemplateLinkPublished,
                serde_json::json!({"bot": bot, "token_hash": "ab".repeat(32)}),
            ),
            (
                EventKind::BotTemplateLinkRevoked,
                serde_json::json!({"bot": bot}),
            ),
        ] {
            value["unexpected"] = serde_json::json!(true);
            assert!(kind.decode(&value).is_err(), "{kind:?}");
        }
    }

    #[test]
    fn a_bot_creation_reuses_the_template_starter_prompt_validation() {
        use crate::record::{BotCreated, EventKind};

        let mut value = serde_json::json!({
            "bot": Id::new(),
            "owner": Id::new(),
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
        });
        let old: BotCreated = serde_json::from_value(value.clone()).unwrap();
        assert!(old.starter_prompts.is_empty());
        assert!(old.validate().is_ok());
        assert!(
            serde_json::to_value(&old)
                .unwrap()
                .get("starter_prompts")
                .is_none(),
            "an empty starter prompt list stays absent from old records"
        );

        value["starter_prompts"] =
            serde_json::json!(["Find a laptop", "Compare prices", "Plan a purchase"]);
        let good: BotCreated = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(good.starter_prompts.len(), 3);
        assert!(good.validate().is_ok());
        assert_eq!(
            serde_json::to_value(&good).unwrap()["starter_prompts"],
            value["starter_prompts"]
        );
        assert!(EventKind::BotCreated.decode(&value).is_ok());

        for prompts in [
            serde_json::json!(["one", "two", "three", "four"]),
            serde_json::json!(["  "]),
            serde_json::json!(["line\nbreak"]),
            serde_json::json!(["x".repeat(161)]),
            serde_json::json!(["same", " same "]),
        ] {
            value["starter_prompts"] = prompts;
            let bad: BotCreated = serde_json::from_value(value.clone()).unwrap();
            assert!(
                bad.validate().is_err(),
                "BotCreated uses the template's starter prompt bounds"
            );
            assert!(
                EventKind::BotCreated.decode(&value).is_err(),
                "BotCreated decode enforces the same starter prompt bounds"
            );
        }
    }
}
