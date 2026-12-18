//! Page event data, wire vocabulary, and validation.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::file::is_sha256;
use crate::id::Id;
use crate::record::EventDataError;

/// The largest title a Page may carry.
pub const MAX_PAGE_TITLE_BYTES: usize = 200;

/// The largest HTML document a Page version may carry.
pub const MAX_PAGE_BYTES: u64 = 2 * 1024 * 1024;

/// The most people one Page may be shared with.
pub const MAX_PAGE_PEOPLE: usize = 100;

/// The media type of every Page version.
pub const PAGE_MEDIA_TYPE: &str = "text/html";

/// A Page does not fit the bounds a Space accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PageError {
    /// The title is empty, too long, or has a control character.
    #[error("a Page title must be 1 to 200 bytes with no control characters")]
    Title,
    /// The version is not a positive number.
    #[error("a Page version must be positive")]
    Version,
    /// The document is empty or over the largest Page a Space accepts.
    #[error("a Page must be between 1 byte and 2 MiB")]
    Size,
    /// The media type is not the HTML Page type.
    #[error("a Page version must be text/html")]
    MediaType,
    /// The digest is not a lowercase hex SHA-256.
    #[error("a Page's sha256 must be 64 lowercase hexadecimal digits")]
    Digest,
    /// A public-link token hash is not a lowercase hex SHA-256.
    #[error("a Page's public-link token hash must be 64 lowercase hexadecimal digits")]
    Token,
    /// The people named do not make a usable sharing list.
    #[error("a Page may be shared with 1 to 100 distinct people")]
    People,
}

impl From<PageError> for EventDataError {
    fn from(error: PageError) -> Self {
        Self::Data(error.to_string())
    }
}

/// Checks a Page title before a Space keeps it.
pub fn check_page_title(title: &str) -> Result<(), PageError> {
    if title.trim().is_empty()
        || title.len() > MAX_PAGE_TITLE_BYTES
        || title.chars().any(char::is_control)
    {
        return Err(PageError::Title);
    }

    Ok(())
}

/// Who may read a Page, besides its owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PageAccess {
    /// Only the owner may read it.
    #[default]
    OwnerOnly,
    /// The owner and the named Users may read it.
    People {
        /// The Users the owner named.
        users: Vec<Id>,
    },
    /// Every member of the Space may read it.
    Space,
    /// Every Group member who can read the Group may read it.
    Group,
    /// Every User who can read the source Board may read it.
    Board,
}

impl PageAccess {
    /// Whether this access lets one account read the Page.
    #[must_use]
    pub fn allows(&self, owner: Id, account: Id) -> bool {
        if owner == account {
            return true;
        }
        match self {
            Self::OwnerOnly => false,
            Self::People { users } => users.contains(&account),
            Self::Space => true,
            // The Space projects Grants for the source container.
            Self::Group | Self::Board => false,
        }
    }

    /// Checks the bounds of a sharing list.
    pub fn validate(&self) -> Result<(), PageError> {
        let Self::People { users } = self else {
            return Ok(());
        };
        if users.is_empty() || users.len() > MAX_PAGE_PEOPLE {
            return Err(PageError::People);
        }
        let mut unique = std::collections::HashSet::with_capacity(users.len());
        if users.iter().any(|person| !unique.insert(*person)) {
            return Err(PageError::People);
        }

        Ok(())
    }
}

/// The data of `neha.page.created`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageCreated {
    /// The Page identifier.
    pub page: Id,
    /// The User who owns it and controls its sharing.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// The Chat it came from.
    pub source_chat: Id,
    /// Its initial title.
    pub title: String,
}

impl PageCreated {
    /// Checks the fields a Page's creation carries.
    pub fn validate(&self) -> Result<(), PageError> {
        check_page_title(&self.title)
    }
}

/// The data of `neha.page.saved`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageSaved {
    /// The Page identifier.
    pub page: Id,
    /// The content version this save appends.
    pub version: u32,
    /// The lowercase hex SHA-256 of the HTML.
    pub sha256: String,
    /// The HTML size in bytes.
    pub size: u64,
    /// Its media type, which is `text/html`.
    pub media_type: String,
}

impl PageSaved {
    /// Checks the fields every Page version carries.
    pub fn validate(&self) -> Result<(), PageError> {
        if self.version == 0 {
            return Err(PageError::Version);
        }
        if self.size == 0 || self.size > MAX_PAGE_BYTES {
            return Err(PageError::Size);
        }
        if self.media_type != PAGE_MEDIA_TYPE {
            return Err(PageError::MediaType);
        }
        if !is_sha256(&self.sha256) {
            return Err(PageError::Digest);
        }

        Ok(())
    }
}

/// The data of `neha.page.renamed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageRenamed {
    /// The Page.
    pub page: Id,
    /// Its new title.
    pub title: String,
}

impl PageRenamed {
    /// Checks the title a rename writes.
    pub fn validate(&self) -> Result<(), PageError> {
        check_page_title(&self.title)
    }
}

/// The data of `neha.page.access.changed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageAccessChanged {
    /// The Page.
    pub page: Id,
    /// The access the Page had before this change.
    pub previous: PageAccess,
    /// The access it has now.
    pub access: PageAccess,
}

impl PageAccessChanged {
    /// Checks the bounds of a Page's access list.
    pub fn validate(&self) -> Result<(), PageError> {
        self.previous.validate()?;
        self.access.validate()
    }
}

/// The data of `neha.page.deleted`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageDeleted {
    /// The Page.
    pub page: Id,
    /// The access the Page had when it was deleted.
    pub access: PageAccess,
    /// The Group whose members could read a Group Page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_chat: Option<Id>,
}

/// The data of `neha.page.transferred`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageTransferred {
    /// The Page whose ownership moved.
    pub page: Id,
    /// The User who left the Space.
    pub from: Id,
    /// The Space Owner who received the read-only archive.
    pub to: Id,
    /// The non-private access the Page had when the transfer was decided.
    pub access: PageAccess,
}

/// The data of `neha.page.archived`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageArchived {
    /// The Page that outlived its author Bot.
    pub page: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// The Bot owner who left the Space.
    pub archived_by: Id,
}

impl PageDeleted {
    /// Checks the sharing list a deletion carries.
    pub fn validate(&self) -> Result<(), PageError> {
        self.access.validate()
    }
}

/// The data of `neha.page.public_link_enabled`.
///
/// The record keeps only the digest of the secret token the link carries, so
/// the event stream never holds a usable link.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PagePublicLinkEnabled {
    /// The Page.
    pub page: Id,
    /// The lowercase hex SHA-256 of the token the link carries.
    pub token_hash: String,
}

impl PagePublicLinkEnabled {
    /// Checks the token digest an enabled link carries.
    pub fn validate(&self) -> Result<(), PageError> {
        check_public_link_token(&self.token_hash)
    }
}

/// The data of `neha.page.public_link_revoked`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PagePublicLinkRevoked {
    /// The Page.
    pub page: Id,
    /// The lowercase hex SHA-256 of the token the revoked link carried.
    pub token_hash: String,
}

impl PagePublicLinkRevoked {
    /// Checks the token digest a revocation names.
    pub fn validate(&self) -> Result<(), PageError> {
        check_public_link_token(&self.token_hash)
    }
}

/// Checks that a public-link token digest is a lowercase hex SHA-256.
fn check_public_link_token(token_hash: &str) -> Result<(), PageError> {
    if is_sha256(token_hash) {
        Ok(())
    } else {
        Err(PageError::Token)
    }
}

/// The kind of Card that opens a Page.
pub const PAGE_CARD_KIND: &str = "page";

/// The Page and version a `page` Card names in its input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageCardReference {
    /// The Page.
    pub page: Id,
    /// The version the Message showed.
    pub version: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventClass;
    use crate::record::{CardData, EventData, EventKind};

    #[test]
    fn a_message_may_carry_a_page_card_without_content() {
        let chat = Id::new();
        let page = Id::new();
        let value = serde_json::json!({
            "message": Id::new(),
            "chat": chat,
            "text": "",
            "card": {
                "kind": "page",
                "input": {"page": page, "version": 2},
            },
        });

        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        let card = data.card.as_ref().expect("the Message carries its Card");
        assert_eq!(card.kind, PAGE_CARD_KIND);
        assert_eq!(card.file, None);
        assert_eq!(
            serde_json::from_value::<PageCardReference>(card.input.clone().unwrap()).unwrap(),
            PageCardReference { page, version: 2 }
        );
        assert!(
            CardData {
                kind: PAGE_CARD_KIND.to_owned(),
                file: None,
                input: Some(serde_json::json!({"page": page})),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
                task: None,
            }
            .validate()
            .is_err(),
            "a Page Card names a version"
        );
        assert!(
            CardData {
                kind: PAGE_CARD_KIND.to_owned(),
                file: Some(Id::new()),
                input: Some(serde_json::json!({"page": page, "version": 1})),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
                task: None,
            }
            .validate()
            .is_err(),
            "a Page Card is not a File Card"
        );
    }

    #[test]
    fn a_page_holds_a_bounded_version() {
        let page = Id::new();
        let saved = PageSaved {
            page,
            version: 1,
            media_type: "text/html".to_owned(),
            size: 5,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned(),
        };
        assert!(saved.validate().is_ok());
        assert!(
            PageCreated {
                page,
                owner: Id::new(),
                bot: Id::new(),
                source_chat: Id::new(),
                title: "Q3".to_owned(),
            }
            .validate()
            .is_ok()
        );
        assert!(check_page_title(" ").is_err());
        assert!(check_page_title(&"a".repeat(MAX_PAGE_TITLE_BYTES + 1)).is_err());
        let mut empty = saved.clone();
        empty.size = 0;
        assert!(empty.validate().is_err());
        let mut large = saved.clone();
        large.size = MAX_PAGE_BYTES + 1;
        assert!(large.validate().is_err());
        assert_eq!(
            EventKind::PageSaved.class(),
            EventClass::Presentation,
            "an older reader skips Page content and reads on"
        );
        assert_eq!(
            crate::surface::event_capability(EventKind::PageSaved),
            Some(crate::surface::PAGE_CAPABILITY),
            "a Page event reaches only a caller that declares the Page capability"
        );
        assert_eq!(
            EventKind::PageSaved.as_str(),
            "neha.page.saved",
            "the Page kind keeps its wire name"
        );
    }

    #[test]
    fn a_public_link_event_carries_a_lowercase_token_digest() {
        let page = Id::new();
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for token_hash in [
            digest.to_owned(),
            digest.to_ascii_uppercase(),
            digest[..63].to_owned(),
            format!("{digest}0"),
            "g".repeat(64),
        ] {
            let enabled = PagePublicLinkEnabled {
                page,
                token_hash: token_hash.clone(),
            };
            let revoked = PagePublicLinkRevoked {
                page,
                token_hash: token_hash.clone(),
            };
            let enabled_result = enabled.validate();
            let revoked_result = revoked.validate();
            let valid = token_hash == digest;
            assert_eq!(enabled_result.is_ok(), valid, "{token_hash}");
            assert_eq!(revoked_result.is_ok(), valid, "{token_hash}");
            if !valid {
                assert_eq!(
                    EventDataError::from(PageError::Token).to_string(),
                    "event data does not match its kind: a Page's public-link token hash must be 64 lowercase hexadecimal digits"
                );
            }
        }
        let value = serde_json::json!({
            "page": page,
            "token_hash": digest,
        });
        assert_eq!(
            EventKind::PagePublicLinkEnabled.decode(&value).unwrap(),
            EventData::PagePublicLinkEnabled(PagePublicLinkEnabled {
                page,
                token_hash: digest.to_owned(),
            })
        );
        assert_eq!(
            EventKind::PagePublicLinkRevoked.decode(&value).unwrap(),
            EventData::PagePublicLinkRevoked(PagePublicLinkRevoked {
                page,
                token_hash: digest.to_owned(),
            })
        );
        assert_eq!(
            EventKind::PagePublicLinkEnabled.as_str(),
            "neha.page.public_link_enabled"
        );
        assert_eq!(
            EventKind::PagePublicLinkRevoked.as_str(),
            "neha.page.public_link_revoked"
        );
        for kind in [
            EventKind::PagePublicLinkEnabled,
            EventKind::PagePublicLinkRevoked,
        ] {
            assert_eq!(
                kind.class(),
                EventClass::Authority,
                "a reader that does not know a public link must stop"
            );
            assert!(
                EventKind::ALL.contains(&kind),
                "the public link kinds belong to the catalog"
            );
        }
    }
}
