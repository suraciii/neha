//! How Page events build the durable Pages Users read.
//!
//! A Page belongs to one Bot and one owner. Its content is immutable once
//! saved as a numbered version; the current version, title, and sharing can
//! change only through the events below, and every change keeps the cursor
//! and timestamp clients use to refresh.

use std::collections::HashMap;

use neha::record::{
    Author, Event, PageAccess, PageAccessChanged, PageArchived, PageCreated, PageDeleted,
    PageRenamed, PageSaved, PageTransferred,
};

use super::*;

/// Creates a Page before its first saved version.
pub(super) fn apply_created(
    state: &mut State,
    event: &Event,
    data: PageCreated,
) -> Result<(), String> {
    let Author::Bot(author) = event.author else {
        return Err("a Page must be authored by a Bot".to_owned());
    };
    let acting = event
        .acting
        .ok_or("a Page names the User it was made for")?;
    if author != data.bot || acting != data.owner {
        return Err("a Page's author and acting User must match its record".to_owned());
    }
    if !state.users.contains_key(&data.owner) {
        return Err("a Page's owner must be an existing User".to_owned());
    }
    if !state.bots.contains_key(&data.bot) {
        return Err("a Page's Bot must exist".to_owned());
    }
    let access = if let Some(chat) = state.chats.get(&data.source_chat) {
        if chat.bot != data.bot || chat.owner != data.owner {
            return Err("a Page must come from its Bot's Chat with its owner".to_owned());
        }
        PageAccess::OwnerOnly
    } else if state.groups.contains_key(&data.source_chat) {
        PageAccess::Group
    } else {
        return Err("a Page must come from an existing Chat or Group".to_owned());
    };
    if state.pages.contains_key(&data.page) {
        return Err("a Page cannot be created twice".to_owned());
    }
    state.pages.insert(
        data.page,
        PageRecord {
            view: PageView {
                id: data.page,
                chat: data.source_chat,
                owner: data.owner,
                bot: data.bot,
                title: data.title,
                access,
                read_only: false,
                current_version: 0,
                media_type: String::new(),
                size: 0,
                sha256: String::new(),
                created: event.at,
                updated: event.at,
                seq: event.seq,
            },
            versions: HashMap::new(),
        },
    );
    Ok(())
}

/// Saves the next immutable version of a Page.
pub(super) fn apply_saved(state: &mut State, event: &Event, data: PageSaved) -> Result<(), String> {
    let Author::Bot(author) = event.author else {
        return Err("a Page version must be authored by a Bot".to_owned());
    };
    let acting = event
        .acting
        .ok_or("a Page version names the User it was made for")?;
    let page = state
        .pages
        .get_mut(&data.page)
        .ok_or("a Page version must belong to an existing Page")?;
    if page.view.bot != author || page.view.owner != acting {
        return Err("a Page version must come from its Page's Bot and owner".to_owned());
    }
    if page.view.read_only {
        return Err("a read-only Page cannot be saved".to_owned());
    }
    let next = page.view.current_version.checked_add(1);
    if next != Some(data.version) {
        return Err("a Page version must follow the current one".to_owned());
    }
    page.view.current_version = data.version;
    page.view.media_type = data.media_type.clone();
    page.view.size = data.size;
    page.view.sha256 = data.sha256.clone();
    page.view.updated = event.at;
    page.view.seq = event.seq;
    page.versions.insert(
        data.version,
        PageVersionView {
            version: data.version,
            media_type: data.media_type,
            size: data.size,
            sha256: data.sha256,
            at: event.at,
            seq: event.seq,
        },
    );
    Ok(())
}

/// Renames a Page as its owner.
pub(super) fn apply_renamed(
    state: &mut State,
    event: &Event,
    data: PageRenamed,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Page rename must be authored by a User".to_owned());
    };
    let page = state
        .pages
        .get_mut(&data.page)
        .ok_or("a renamed Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner renames it".to_owned());
    }
    page.view.title = data.title;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Changes a Page's sharing as its owner.
pub(super) fn apply_access_changed(
    state: &mut State,
    event: &Event,
    data: PageAccessChanged,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Page sharing change must be authored by a User".to_owned());
    };
    let page = state
        .pages
        .get_mut(&data.page)
        .ok_or("a shared Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner changes its sharing".to_owned());
    }
    if page.view.access != data.previous {
        return Err("a Page sharing change must start from its current access".to_owned());
    }
    if page.view.access == PageAccess::Group || data.access == PageAccess::Group {
        return Err("a Group Page is shared with its Group".to_owned());
    }
    data.access.validate().map_err(|error| error.to_string())?;
    if let PageAccess::People { users } = &data.access {
        for user in users {
            if *user == page.view.owner || !state.users.contains_key(user) {
                return Err("a Page's People must be other existing Users".to_owned());
            }
        }
    }
    page.view.access = data.access;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Deletes a Page as its owner.
pub(super) fn apply_deleted(
    state: &mut State,
    event: &Event,
    data: PageDeleted,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Page delete must be authored by a User".to_owned());
    };
    let page = state
        .pages
        .get(&data.page)
        .ok_or("a deleted Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner deletes it".to_owned());
    }
    if page.view.access != data.access {
        return Err("a Page deletion must carry its current access".to_owned());
    }
    if data.source_chat.is_some_and(|chat| chat != page.view.chat) {
        return Err("a Page deletion names its own Conversation".to_owned());
    }
    state.pages.remove(&data.page);
    Ok(())
}

/// Transfers a departed User's shared Page to the Space Owner as a read-only
/// archive. The existing People, Space, or Group audience stays unchanged.
pub(super) fn apply_transferred(
    state: &mut State,
    event: &Event,
    data: PageTransferred,
) -> Result<(), String> {
    let Author::User(from) = event.author else {
        return Err("a Page transfer must be authored by a User".to_owned());
    };
    if from != data.from || !state.users.contains_key(&from) {
        return Err("a Page transfer names its departing owner".to_owned());
    }
    if !state
        .users
        .get(&data.to)
        .is_some_and(|user| user.role.owns())
    {
        return Err("a Page transfers only to the Space Owner".to_owned());
    }
    let page = state
        .pages
        .get_mut(&data.page)
        .ok_or("a transferred Page must exist")?;
    if page.view.owner != data.from || page.view.read_only {
        return Err("only a departing owner's editable Page transfers".to_owned());
    }
    if data.access == PageAccess::OwnerOnly || page.view.access != data.access {
        return Err("a Page transfer must keep the non-private access it names".to_owned());
    }
    page.view.owner = data.to;
    page.view.read_only = true;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Keeps another User's Page when its author Bot's owner leaves the Space.
pub(super) fn apply_archived(
    state: &mut State,
    event: &Event,
    data: PageArchived,
) -> Result<(), String> {
    let Author::User(archived_by) = event.author else {
        return Err("a Page archive must be authored by a User".to_owned());
    };
    if archived_by != data.archived_by {
        return Err("a Page archive names its author".to_owned());
    }
    let bot = state
        .bots
        .get(&data.bot)
        .ok_or("an archived Page's Bot must exist")?;
    if bot.owner != archived_by {
        return Err("only a Bot's owner archives its Pages on leave".to_owned());
    }
    let page = state
        .pages
        .get_mut(&data.page)
        .ok_or("an archived Page must exist")?;
    if page.view.bot != data.bot || page.view.owner == archived_by {
        return Err("only another User's Page outlives its Bot's owner".to_owned());
    }
    if !page.view.read_only {
        page.view.read_only = true;
        page.view.updated = event.at;
        page.view.seq = event.seq;
    }
    Ok(())
}

impl State {
    /// Returns a Page by identifier.
    #[must_use]
    pub fn page(&self, page: Id) -> Option<&PageView> {
        self.pages.get(&page).map(|record| &record.view)
    }

    /// Returns a Page the account may read.
    ///
    /// Page access is independent of the Chat it came from and of the Bot
    /// that authored it: the owner, the People the owner named, or every
    /// member of a Space-shared Page may read it.
    #[must_use]
    pub fn reads_page(&self, page: Id, account: Id) -> Option<&PageView> {
        self.page(page)
            .filter(|page| self.page_readable(page, account))
    }

    /// Returns the Pages one Bot hosts that the account may read.
    #[must_use]
    pub fn pages_for(&self, bot: Id, account: Id) -> Vec<PageSummaryView> {
        let mut pages: Vec<PageSummaryView> = self
            .pages
            .values()
            .map(|record| &record.view)
            .filter(|page| page.bot == bot && self.page_readable(page, account))
            .map(|page| PageSummaryView {
                id: page.id,
                chat: page.chat,
                title: page.title.clone(),
                current_version: page.current_version,
                owner: page.owner,
                bot: page.bot,
                access: page.access.clone(),
                shared: page.owner != account,
                updated: page.updated,
            })
            .collect();
        pages.sort_by(|left, right| {
            right
                .updated
                .cmp(&left.updated)
                .then_with(|| left.id.cmp(&right.id))
        });
        pages
    }
}
