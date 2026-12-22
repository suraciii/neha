use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::record::{Author, PageAccess};
use crate::seq::Seq;
use crate::time::Timestamp;

/// One File as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct FileSummary {
    /// The File.
    pub id: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Its name.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// Its size in bytes.
    pub size: u64,
    /// Its lowercase hex SHA-256.
    pub sha256: String,
    /// Who sent it.
    pub author: Author,
    /// The User a Bot acted for, when a Bot sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// When the record holds it.
    pub at: Timestamp,
    /// The cursor of the event that recorded it.
    pub seq: Seq,
}

/// One Page as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageView {
    /// The Page.
    pub id: Id,
    /// The Chat the Page came from.
    pub chat: Id,
    /// The User who owns it and controls its sharing.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// Its current title.
    pub title: String,
    /// Who may read it besides the owner.
    pub access: PageAccess,
    /// Whether ownership moved here after the previous owner left the Space.
    #[serde(default)]
    pub read_only: bool,
    /// Its current content version.
    pub current_version: u32,
    /// The current version's media type.
    pub media_type: String,
    /// The current version's size in bytes.
    pub size: u64,
    /// The current version's lowercase hex SHA-256.
    pub sha256: String,
    /// When the record first held it.
    pub created: Timestamp,
    /// When its current version was saved or it was renamed.
    pub updated: Timestamp,
    /// The cursor of the latest event that changed it.
    pub seq: Seq,
    /// The owner's active public read-only link, when one exists.
    ///
    /// Only the owner's `page_show` fills this; every other reader sees it
    /// omitted. The URL is derived from the origin the deployment configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub public_link: Option<PagePublicLinkView>,
}

/// One Page's active public read-only link as its owner reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PagePublicLinkView {
    /// The complete public URL the owner can copy or encode as a QR code.
    pub url: String,
    /// When the link was enabled.
    pub enabled_at: Timestamp,
}

/// One Page as a Library row reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageSummary {
    /// The Page.
    pub id: Id,
    /// The Chat the Page came from.
    pub chat: Id,
    /// Its current title.
    pub title: String,
    /// Its current content version.
    pub current_version: u32,
    /// The User who owns it.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// Who may read it besides the owner.
    pub access: PageAccess,
    /// Whether the viewer is not its owner.
    pub shared: bool,
    /// When its current version was saved or it was renamed.
    pub updated: Timestamp,
}

/// One Bot's Library: the Pages it hosts and the Files it delivered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageLibraryView {
    /// The Bot whose Library this is.
    pub bot: Id,
    /// The Pages the caller may read.
    pub pages: Vec<PageSummary>,
    /// The Files the Bot delivered in Chats the caller may read.
    pub files: Vec<FileSummary>,
    /// The caller's pins among the currently readable Pages and Files.
    #[serde(default)]
    pub pins: Vec<LibraryPinKey>,
}

/// The position of one Page in a Board Library's regular Page list.
///
/// The cursor names the last Page the previous page returned, in the
/// `updated DESC, page_id DESC` order the Board Library reads, so the next
/// page continues with older Pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct LibraryPageCursor {
    /// The last returned Page's update time.
    pub updated: Timestamp,
    /// The last returned Page's identifier.
    pub page: Id,
}

/// What kind of Library item a pin names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum LibraryPinKind {
    /// A File.
    File,
    /// A Page.
    Page,
}

impl LibraryPinKind {
    /// Returns the wire and stored slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Page => "page",
        }
    }
}

/// One pinned File or Page in a Library scope.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct LibraryPinKey {
    /// Whether the item is a File or a Page.
    pub item_kind: LibraryPinKind,
    /// The pinned File or Page.
    pub item_id: Id,
}
