//! How Page events build the durable Pages Users read.
//!
//! A Page belongs to one Bot and one owner. Its content is immutable once
//! saved as a numbered version; the current version, title, and sharing can
//! change only through the events below, and every change keeps the cursor
//! and timestamp clients use to refresh.

use std::collections::{HashMap, HashSet};

use neha::record::{
    Author, Event, PageAccess, PageAccessChanged, PageArchived, PageCreated, PageDeleted,
    PageRenamed, PageSaved, PageTransferred,
};

use super::*;

/// Creates a Page before its first saved version.
pub(super) fn apply_created<S>(
    state: &mut S,
    event: &Event,
    data: PageCreated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::Bot(author) = event.author else {
        return Err("a Page must be authored by a Bot".to_owned());
    };
    let acting = event
        .acting
        .ok_or("a Page names the User it was made for")?;
    if author != data.bot || acting != data.owner {
        return Err("a Page's author and acting User must match its record".to_owned());
    }
    if state.user(&data.owner).is_none() {
        return Err("a Page's owner must be an existing User".to_owned());
    }
    if state.bot(&data.bot).is_none() {
        return Err("a Page's Bot must exist".to_owned());
    }
    let access = if let Some(chat) = state.chat(&data.source_chat) {
        if chat.bot != data.bot || chat.owner != data.owner {
            return Err("a Page must come from its Bot's Chat with its owner".to_owned());
        }
        PageAccess::OwnerOnly
    } else if state.group(&data.source_chat).is_some() {
        PageAccess::Group
    } else {
        return Err("a Page must come from an existing Chat or Group".to_owned());
    };
    if present(state.page(&data.page))? {
        return Err("a Page cannot be created twice".to_owned());
    }
    state.insert_page(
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
pub(super) fn apply_saved<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: PageSaved,
) -> Result<(), String> {
    let Author::Bot(author) = event.author else {
        return Err("a Page version must be authored by a Bot".to_owned());
    };
    let acting = event
        .acting
        .ok_or("a Page version names the User it was made for")?;
    let page = required(
        state.page_mut(&data.page),
        "a Page version must belong to an existing Page",
    )?;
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
pub(super) fn apply_renamed<S>(
    state: &mut S,
    event: &Event,
    data: PageRenamed,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Page rename must be authored by a User".to_owned());
    };
    let page = required(state.page_mut(&data.page), "a renamed Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner renames it".to_owned());
    }
    page.view.title = data.title;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Changes a Page's sharing as its owner.
pub(super) fn apply_access_changed<S>(
    state: &mut S,
    event: &Event,
    data: PageAccessChanged,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Page sharing change must be authored by a User".to_owned());
    };
    let page = required(state.page(&data.page), "a shared Page must exist")?;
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
            if *user == page.view.owner || state.user(user).is_none() {
                return Err("a Page's People must be other existing Users".to_owned());
            }
        }
    }
    let page = required(state.page_mut(&data.page), "a shared Page must exist")?;
    page.view.access = data.access;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Deletes a Page as its owner.
pub(super) fn apply_deleted<S>(
    state: &mut S,
    event: &Event,
    data: PageDeleted,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Page delete must be authored by a User".to_owned());
    };
    let page = required(state.page(&data.page), "a deleted Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner deletes it".to_owned());
    }
    if page.view.access != data.access {
        return Err("a Page deletion must carry its current access".to_owned());
    }
    if data.source_chat.is_some_and(|chat| chat != page.view.chat) {
        return Err("a Page deletion names its own Conversation".to_owned());
    }
    state.remove_page(&data.page);
    Ok(())
}

/// Transfers a departed User's shared Page to the Space Owner as a read-only
/// archive. The existing People, Space, or Group audience stays unchanged.
pub(super) fn apply_transferred<S>(
    state: &mut S,
    event: &Event,
    data: PageTransferred,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(from) = event.author else {
        return Err("a Page transfer must be authored by a User".to_owned());
    };
    if from != data.from || state.user(&from).is_none() {
        return Err("a Page transfer names its departing owner".to_owned());
    }
    if !state.user(&data.to).is_some_and(|user| user.role.owns()) {
        return Err("a Page transfers only to the Space Owner".to_owned());
    }
    let page = required(state.page_mut(&data.page), "a transferred Page must exist")?;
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
pub(super) fn apply_archived<S>(
    state: &mut S,
    event: &Event,
    data: PageArchived,
) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(archived_by) = event.author else {
        return Err("a Page archive must be authored by a User".to_owned());
    };
    if archived_by != data.archived_by {
        return Err("a Page archive names its author".to_owned());
    }
    let bot = state
        .bot(&data.bot)
        .ok_or("an archived Page's Bot must exist")?;
    if bot.owner != archived_by {
        return Err("only a Bot's owner archives its Pages on leave".to_owned());
    }
    let page = required(state.page_mut(&data.page), "an archived Page must exist")?;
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

/// Updates the lightweight ACL index after the shared reducer has validated and
/// applied an event. Content-only Page events deliberately do not touch it.
pub(super) fn sync_event_acls<S: StateAccess>(state: &mut S, event: &Event) -> Result<(), String> {
    match event.kind {
        EventKind::PageCreated
        | EventKind::PageAccessChanged
        | EventKind::PageTransferred
        | EventKind::PageDeleted => {
            let page = event_id(event, "page").ok_or("a Page event names its Page")?;
            sync_page_acl(state, page)?;
        }
        EventKind::BotDeleted => sync_bot_deleted_page_acls(state),
        EventKind::UserRemoved => sync_removed_user_page_acls(state, event)?,
        EventKind::PageSaved
        | EventKind::PageRenamed
        | EventKind::PageArchived
        | EventKind::GroupDeleted => {}
        _ => {}
    }
    Ok(())
}

fn sync_page_acl<S: StateAccess>(state: &mut S, page: Id) -> Result<(), String> {
    let acl = optional(state.page(&page))?.map(|record| PageAcl {
        owner: record.view.owner,
        access: record.view.access.clone(),
        source_chat: record.view.chat,
    });
    match acl {
        Some(acl) => {
            state.insert_page_acl(page, acl);
        }
        None => {
            state.remove_page_acl(&page);
        }
    }
    Ok(())
}

fn sync_bot_deleted_page_acls<S: StateAccess>(state: &mut S) {
    let live_pages = state
        .pages_entries()
        .map(|(id, _)| *id)
        .collect::<HashSet<_>>();
    let removed = state
        .page_acl_entries()
        .filter_map(|(id, _)| (!live_pages.contains(id)).then_some(*id))
        .collect::<Vec<_>>();
    for page in removed {
        state.remove_page_acl(&page);
    }
}

fn sync_removed_user_page_acls<S: StateAccess>(state: &mut S, event: &Event) -> Result<(), String> {
    let user = event_id(event, "user").ok_or("a removed User event names its User")?;
    let live_pages = state
        .pages_entries()
        .map(|(id, page)| {
            (
                *id,
                PageAcl {
                    owner: page.view.owner,
                    access: page.view.access.clone(),
                    source_chat: page.view.chat,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let affected = state
        .page_acl_entries()
        .filter_map(|(id, acl)| (acl.owner == user).then_some(*id))
        .collect::<Vec<_>>();
    for page in affected {
        match live_pages.get(&page) {
            Some(acl) => {
                state.insert_page_acl(page, acl.clone());
            }
            None => {
                state.remove_page_acl(&page);
            }
        }
    }
    Ok(())
}

fn event_id(event: &Event, key: &str) -> Option<Id> {
    event
        .data
        .get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(|id| id.parse().ok())
}

impl State {
    /// Returns a Page by identifier.
    #[must_use]
    pub fn page(&self, page: Id) -> Option<&PageView> {
        self.pages.get(&page).map(|record| &record.view)
    }

    /// Returns the lightweight authorization facts for a Page.
    #[must_use]
    pub fn page_acl(&self, page: Id) -> Option<&PageAcl> {
        self.page_acls.get(&page)
    }

    /// Returns a Page the account may read.
    ///
    /// Page access is independent of the Chat it came from and of the Bot
    /// that authored it: the owner, the People the owner named, or every
    /// member of a Space-shared Page may read it.
    #[must_use]
    pub fn reads_page(&self, page: Id, account: Id) -> Option<&PageView> {
        self.page_readable(page, account)
            .then(|| self.page(page))
            .flatten()
    }

    /// Returns the Pages one Bot hosts that the account may read.
    #[must_use]
    pub fn pages_for(&self, bot: Id, account: Id) -> Vec<PageSummaryView> {
        let mut pages: Vec<PageSummaryView> = self
            .pages
            .values()
            .map(|record| &record.view)
            .filter_map(|page| {
                let acl = self.page_acls.get(&page.id)?;
                (page.bot == bot && self.page_readable(page.id, account)).then(|| PageSummaryView {
                    id: page.id,
                    chat: acl.source_chat,
                    title: page.title.clone(),
                    current_version: page.current_version,
                    owner: acl.owner,
                    bot: page.bot,
                    access: acl.access.clone(),
                    shared: acl.owner != account,
                    updated: page.updated,
                })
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

#[cfg(test)]
mod acl_tests {
    use super::*;
    use crate::state::{OverlayState, ReadSet, apply_event};
    use neha::record::{EventKind, KIND_VERSION};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    fn event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64) -> Event {
        Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind,
            version: KIND_VERSION,
            at: Timestamp::UNIX_EPOCH,
            author,
            acting: None,
            command: None,
            data,
        }
    }

    fn acted(
        kind: EventKind,
        author: Author,
        acting: Id,
        data: serde_json::Value,
        seq: i64,
    ) -> Event {
        let mut event = event(kind, author, data, seq);
        event.acting = Some(acting);
        event
    }

    fn user(state: &mut State, id: Id, is_admin: bool, seq: i64) {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": id.to_string(), "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }

    fn add_bot(state: &mut State, owner: Id, bot: Id, seq: i64) -> Id {
        let computer = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                seq + 1,
            ))
            .unwrap();
        computer
    }

    fn chat(state: &mut State, owner: Id, bot: Id, seq: i64) -> Id {
        let chat = Id::new();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                seq,
            ))
            .unwrap();
        chat
    }

    fn page(state: &mut State, owner: Id, bot: Id, chat: Id, seq: i64) -> Id {
        let page = Id::new();
        state
            .apply(&acted(
                EventKind::PageCreated,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "page": page,
                    "owner": owner,
                    "bot": bot,
                    "source_chat": chat,
                    "title": "Report",
                }),
                seq,
            ))
            .unwrap();
        page
    }

    #[test]
    fn page_acl_tracks_only_access_owner_and_source_chat() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = State::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        let chat = chat(&mut state, owner, bot, 5);
        let page = page(&mut state, owner, bot, chat, 6);
        let created = PageAcl {
            owner,
            access: PageAccess::OwnerOnly,
            source_chat: chat,
        };
        assert_eq!(state.page_acls[&page], created);

        state
            .apply(&acted(
                EventKind::PageSaved,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "page": page,
                    "version": 1,
                    "media_type": "text/html",
                    "size": 1,
                    "sha256": "a".repeat(64),
                }),
                7,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::PageRenamed,
                Author::User(owner),
                serde_json::json!({"page": page, "title": "Renamed"}),
                8,
            ))
            .unwrap();
        assert_eq!(state.page_acls[&page], created);

        state
            .apply(&event(
                EventKind::PageAccessChanged,
                Author::User(owner),
                serde_json::json!({
                    "page": page,
                    "previous": {"kind": "owner_only"},
                    "access": {"kind": "people", "users": [member]},
                }),
                9,
            ))
            .unwrap();
        assert_eq!(
            state.page_acls[&page],
            PageAcl {
                owner,
                access: PageAccess::People {
                    users: vec![member]
                },
                source_chat: chat,
            }
        );
        assert!(state.page_readable(page, member));

        state
            .apply(&event(
                EventKind::PageDeleted,
                Author::User(owner),
                serde_json::json!({
                    "page": page,
                    "access": {"kind": "people", "users": [member]},
                }),
                10,
            ))
            .unwrap();
        assert!(!state.page_acls.contains_key(&page));
        assert!(!state.page_readable(page, owner));
    }

    #[test]
    fn transfer_archive_and_bot_delete_update_only_the_affected_page_acls() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = State::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        let member_chat = chat(&mut state, member, bot, 6);
        let owner_chat = chat(&mut state, owner, bot, 7);
        let archived = page(&mut state, member, bot, member_chat, 8);
        let archived_acl = state.page_acls[&archived].clone();
        state
            .apply(&event(
                EventKind::PageArchived,
                Author::User(owner),
                serde_json::json!({"page": archived, "bot": bot, "archived_by": owner}),
                9,
            ))
            .unwrap();
        assert_eq!(state.page_acls[&archived], archived_acl);

        let transferred = page(&mut state, member, bot, member_chat, 10);
        state
            .apply(&event(
                EventKind::PageAccessChanged,
                Author::User(member),
                serde_json::json!({
                    "page": transferred,
                    "previous": {"kind": "owner_only"},
                    "access": {"kind": "space"},
                }),
                11,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::PageTransferred,
                Author::User(member),
                serde_json::json!({
                    "page": transferred,
                    "from": member,
                    "to": owner,
                    "access": {"kind": "space"},
                }),
                12,
            ))
            .unwrap();
        assert_eq!(
            state.page_acls[&transferred],
            PageAcl {
                owner,
                access: PageAccess::Space,
                source_chat: member_chat,
            }
        );

        let deleted = page(&mut state, owner, bot, owner_chat, 13);
        state
            .apply(&event(
                EventKind::BotDeleted,
                Author::User(owner),
                serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
                14,
            ))
            .unwrap();
        assert!(state.page_acls.contains_key(&archived));
        assert!(state.page_acls.contains_key(&transferred));
        assert!(!state.page_acls.contains_key(&deleted));
    }

    #[test]
    fn user_removal_deletes_private_acls_and_transfers_shared_acls() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = State::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        let chat = chat(&mut state, member, bot, 6);
        let private = page(&mut state, member, bot, chat, 7);
        let shared = page(&mut state, member, bot, chat, 8);
        state
            .apply(&event(
                EventKind::PageAccessChanged,
                Author::User(member),
                serde_json::json!({
                    "page": shared,
                    "previous": {"kind": "owner_only"},
                    "access": {"kind": "space"},
                }),
                9,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::UserRemoved,
                Author::User(member),
                serde_json::json!({"user": member, "owner": owner}),
                10,
            ))
            .unwrap();
        assert!(!state.page_acls.contains_key(&private));
        assert_eq!(
            state.page_acls[&shared],
            PageAcl {
                owner,
                access: PageAccess::Space,
                source_chat: chat,
            }
        );
        assert!(state.pages[&shared].view.read_only);
    }

    #[test]
    fn group_deletion_keeps_the_acl_but_removes_group_read_access() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = State::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        let group = Id::new();
        state
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                5,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "principal": {"kind": "user", "id": member},
                    "role": "read",
                }),
                6,
            ))
            .unwrap();
        let page = page(&mut state, owner, bot, group, 7);
        assert!(state.page_readable(page, member));
        let mut members = vec![owner, member];
        members.sort_unstable();
        state
            .apply(&event(
                EventKind::GroupDeleted,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "deleted_by": owner,
                    "members": members,
                    "was_public": false,
                }),
                8,
            ))
            .unwrap();
        assert_eq!(
            state.page_acls[&page],
            PageAcl {
                owner,
                access: PageAccess::Group,
                source_chat: group,
            }
        );
        assert!(state.page_readable(page, owner));
        assert!(!state.page_readable(page, member));
    }

    #[test]
    fn snapshot_restore_and_overlay_patch_rebuild_the_same_page_acls() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut base = State::default();
        user(&mut base, owner, true, 1);
        user(&mut base, member, false, 2);
        add_bot(&mut base, owner, bot, 3);
        let chat = chat(&mut base, owner, bot, 5);
        let page = page(&mut base, owner, bot, chat, 6);
        let change = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "people", "users": [member]},
            }),
            7,
        );
        let mut direct = base.clone();
        direct.apply(&change).unwrap();
        let mut overlay = OverlayState::new(&base, ReadSet::all());
        apply_event(&mut overlay, &change).unwrap();
        let delta = overlay.into_delta();
        let mut patched = base.clone();
        delta.apply_to(&mut patched);
        assert_eq!(patched, direct);

        let snapshot = serde_cbor_2::to_vec(&direct).unwrap();
        let mut decoded: State = serde_cbor_2::from_slice(&snapshot).unwrap();
        assert!(decoded.page_acls.is_empty());
        decoded.prune_finished_replay_state();
        assert_eq!(decoded.page_acls, direct.page_acls);
        let mut restored = State::default();
        restored.restore_snapshot(&decoded).unwrap();
        assert_eq!(restored, direct);
    }
}
