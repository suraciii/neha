//! How Page events build the durable Pages Users read.
//!
//! A Page belongs to one Bot and one owner. Its content is immutable once
//! saved as a numbered version; the current version, title, and sharing can
//! change only through the events below, and every change keeps the cursor
//! and timestamp clients use to refresh.

use std::collections::HashMap;

use neha::record::{
    Author, Event, PageAccess, PageAccessChanged, PageArchived, PageCreated, PageDeleted,
    PagePublicLinkEnabled, PagePublicLinkRevoked, PageRenamed, PageSaved, PageTransferred,
};

use super::*;

/// Creates a Page before its first saved version.
pub(super) fn apply_created<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PageCreated,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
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
    } else if state.container_kind(data.source_chat) == Some(ContainerKind::Board) {
        PageAccess::Board
    } else {
        return Err("a Page must come from an existing Chat or Group".to_owned());
    };
    if present(cold.page(&data.page))? {
        return Err("a Page cannot be created twice".to_owned());
    }
    cold.insert_page(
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
                public_link: None,
            },
            versions: HashMap::new(),
        },
    );
    Ok(())
}

/// Saves the next immutable version of a Page.
pub(super) fn apply_saved<S: StateAccess, C: ColdAccess>(
    _state: &mut S,
    cold: &mut C,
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
        cold.page_mut(&data.page),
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
pub(super) fn apply_renamed<S, C>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PageRenamed,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Page rename must be authored by a User".to_owned());
    };
    let page = required(cold.page_mut(&data.page), "a renamed Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner renames it".to_owned());
    }
    page.view.title = data.title;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Changes a Page's sharing as its owner.
pub(super) fn apply_access_changed<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PageAccessChanged,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Page sharing change must be authored by a User".to_owned());
    };
    let page = required(cold.page(&data.page), "a shared Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner changes its sharing".to_owned());
    }
    if page.view.access != data.previous {
        return Err("a Page sharing change must start from its current access".to_owned());
    }
    // Group access follows the original source, exactly like Board access:
    // the owner may switch between Group and the other audiences only while
    // they belong to the source Group, and a Page is never retargeted to
    // another Group.
    if data.access == PageAccess::Group
        && (state.container_kind(page.view.chat) != Some(ContainerKind::Group)
            || !state
                .container_role(page.view.chat, author)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Read)))
    {
        return Err("a Page can be shared only with its source Group".to_owned());
    }
    if data.access == PageAccess::Board
        && (state.container_kind(page.view.chat) != Some(ContainerKind::Board)
            || !state.reads_container(page.view.chat, author))
    {
        return Err("a Page can be shared only with its source Board".to_owned());
    }
    data.access.validate().map_err(|error| error.to_string())?;
    if let PageAccess::People { users } = &data.access {
        for user in users {
            if *user == page.view.owner || state.user(user).is_none() {
                return Err("a Page's People must be other existing Users".to_owned());
            }
        }
    }
    let page = required(cold.page_mut(&data.page), "a shared Page must exist")?;
    page.view.access = data.access;
    page.view.updated = event.at;
    page.view.seq = event.seq;
    Ok(())
}

/// Deletes a Page as its owner.
pub(super) fn apply_deleted<S, C>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PageDeleted,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let Author::User(author) = event.author else {
        return Err("a Page delete must be authored by a User".to_owned());
    };
    let page = required(cold.page(&data.page), "a deleted Page must exist")?;
    if page.view.owner != author {
        return Err("only a Page's owner deletes it".to_owned());
    }
    if page.view.access != data.access {
        return Err("a Page deletion must carry its current access".to_owned());
    }
    if data.source_chat.is_some_and(|chat| chat != page.view.chat) {
        return Err("a Page deletion names its own Conversation".to_owned());
    }
    cold.remove_page(&data.page);
    Ok(())
}

/// Transfers a departed User's shared Page to the Space Owner as a read-only
/// archive. The existing People, Space, or Group audience stays unchanged.
pub(super) fn apply_transferred<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PageTransferred,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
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
    let page = required(cold.page_mut(&data.page), "a transferred Page must exist")?;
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
pub(super) fn apply_archived<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PageArchived,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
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
    let page = required(cold.page_mut(&data.page), "an archived Page must exist")?;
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

/// Validates that a Page's owner enables its public link.
///
/// The link is projected straight from the events, so the State keeps nothing
/// for it: only the owner of an existing Page may enable a public link.
pub(super) fn apply_public_link_enabled<S, C>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PagePublicLinkEnabled,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    check_public_link_owner(cold, event, data.page)
}

/// Validates that a Page's owner revokes its public link.
///
/// The event names the token digest it retires. Whether that digest is still
/// the Page's current link is a question for the projection, which sees every
/// enable event of the batch, so the State only checks the owner here.
pub(super) fn apply_public_link_revoked<S, C>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    data: PagePublicLinkRevoked,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    check_public_link_owner(cold, event, data.page)
}

/// Checks that a public-link event is written by the Page's owner.
fn check_public_link_owner<C: ColdAccess>(
    cold: &mut C,
    event: &Event,
    page: Id,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a public link must be managed by a User".to_owned());
    };
    let record = required(cold.page(&page), "a public link's Page must exist")?;
    if record.view.owner != author {
        return Err("only a Page's owner manages its public link".to_owned());
    }
    Ok(())
}

/// Updates the lightweight ACL index after the shared reducer has validated and
/// applied an event. Content-only Page events deliberately do not touch it.
///
/// A Bot or User cascade maintains its own ACLs while it removes the resources,
/// so this index refresh never runs after those events.
pub(super) fn sync_event_acls<C: ColdAccess>(cold: &mut C, event: &Event) -> Result<(), String> {
    match event.kind {
        EventKind::PageCreated
        | EventKind::PageAccessChanged
        | EventKind::PageTransferred
        | EventKind::PageArchived
        | EventKind::PageDeleted => {
            let page = event_id(event, "page").ok_or("a Page event names its Page")?;
            sync_page_acl(cold, page)?;
        }
        EventKind::PageSaved
        | EventKind::PageRenamed
        | EventKind::PagePublicLinkEnabled
        | EventKind::PagePublicLinkRevoked
        | EventKind::GroupDeleted => {}
        _ => {}
    }
    Ok(())
}

fn sync_page_acl<C: ColdAccess>(cold: &mut C, page: Id) -> Result<(), String> {
    let acl = optional(cold.page(&page))?.map(|record| PageAcl {
        owner: record.view.owner,
        access: record.view.access.clone(),
        source_chat: record.view.chat,
        bot: record.view.bot,
        read_only: record.view.read_only,
    });
    match acl {
        Some(acl) => {
            cold.insert_page_acl(page, acl);
        }
        None => {
            cold.remove_page_acl(&page);
        }
    }
    Ok(())
}

/// Deletes the Pages a departing Bot leaves no read-only archive for.
///
/// The ACL index is complete even when Page bodies are not loaded, so the
/// cascade reads it instead of scanning `pages`. The same Page identifiers
/// drive the Page records and their ACLs: applying the delta to the committed
/// State removes a Page even when the partial base did not carry it, and an
/// ACL an unrelated Bot or a read-only archive owns is never touched.
pub(super) fn sync_bot_deleted_page_acls<C: ColdAccess>(cold: &mut C, bot: Id) {
    let removed = cold
        .page_acl_entries()
        .filter_map(|(page, acl)| (acl.bot == bot && !acl.read_only).then_some(*page))
        .collect::<Vec<_>>();
    for page in removed {
        cold.remove_page_known(&page);
        cold.remove_page_acl(&page);
    }
}

/// Removes a departed User's private Pages and transfers their shared Pages to
/// the Space Owner as read-only archives.
///
/// The ACL index names every affected Page without reading Page bodies. A
/// private Page is deleted by identifier, so a partial base cannot keep it
/// alive. A shared Page's record still has to become the Owner's read-only
/// archive, so a missing or unloaded record is an inconsistency the event
/// fails closed on instead of dropping its ACL.
pub(super) fn sync_removed_user_page_acls<S: StateAccess, C: ColdAccess>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    user: Id,
    owner: Id,
    solo_boards: &std::collections::HashSet<Id>,
) -> Result<(), String> {
    let affected = cold
        .page_acl_entries()
        .filter_map(|(page, acl)| {
            (acl.owner == user).then_some((*page, acl.access.clone(), acl.source_chat))
        })
        .collect::<Vec<_>>();
    for (page, access, source_chat) in affected {
        if access == PageAccess::OwnerOnly
            || (access == PageAccess::Board && solo_boards.contains(&source_chat))
        {
            cold.remove_page_known(&page);
            cold.remove_page_acl(&page);
            continue;
        }
        let acl = {
            let page = required(cold.page_mut(&page), "a transferred Page must exist")?;
            page.view.owner = owner;
            page.view.read_only = true;
            page.view.updated = event.at;
            page.view.seq = event.seq;
            PageAcl {
                owner: page.view.owner,
                access: page.view.access.clone(),
                source_chat: page.view.chat,
                bot: page.view.bot,
                read_only: page.view.read_only,
            }
        };
        cold.insert_page_acl(page, acl);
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

#[cfg(test)]
mod acl_tests {
    use super::*;
    use crate::state::tests::ApplyEventTest;
    use crate::state::{OverlayState, ReadSet, ReplayState, apply_event};
    use neha::record::{EventDataError, EventDraft, EventKind, KIND_VERSION};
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

    fn user(state: &mut impl ApplyEventTest, id: Id, is_admin: bool, seq: i64) {
        state
            .apply_event_test(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": id.to_string(), "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }

    fn add_bot(state: &mut impl ApplyEventTest, owner: Id, bot: Id, seq: i64) -> Id {
        let computer = Id::new();
        state
            .apply_event_test(&event(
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
            .apply_event_test(&event(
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

    fn chat(state: &mut impl ApplyEventTest, owner: Id, bot: Id, seq: i64) -> Id {
        let chat = Id::new();
        state
            .apply_event_test(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                seq,
            ))
            .unwrap();
        chat
    }

    fn page(state: &mut impl ApplyEventTest, owner: Id, bot: Id, chat: Id, seq: i64) -> Id {
        let page = Id::new();
        state
            .apply_event_test(&acted(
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
    fn page_acl_tracks_access_owner_source_chat_and_read_only() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        let chat = chat(&mut state, owner, bot, 5);
        let page = page(&mut state, owner, bot, chat, 6);
        let created = PageAcl {
            owner,
            access: PageAccess::OwnerOnly,
            source_chat: chat,
            bot,
            read_only: false,
        };
        assert_eq!(state.page_acl(page), Some(&created));

        state
            .apply_event_test(&acted(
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
            .apply_event_test(&event(
                EventKind::PageRenamed,
                Author::User(owner),
                serde_json::json!({"page": page, "title": "Renamed"}),
                8,
            ))
            .unwrap();
        assert_eq!(state.page_acl(page), Some(&created));

        state
            .apply_event_test(&event(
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
            state.page_acl(page),
            Some(&PageAcl {
                owner,
                access: PageAccess::People {
                    users: vec![member]
                },
                source_chat: chat,
                bot,
                read_only: false,
            })
        );
        assert!(state.page_readable(page, member));

        state
            .apply_event_test(&event(
                EventKind::PageDeleted,
                Author::User(owner),
                serde_json::json!({
                    "page": page,
                    "access": {"kind": "people", "users": [member]},
                }),
                10,
            ))
            .unwrap();
        assert!(state.page_acl(page).is_none());
        assert!(!state.page_readable(page, owner));
    }

    #[test]
    fn transfer_archive_and_bot_delete_update_only_the_affected_page_acls() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        state
            .apply_event_test(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        let member_chat = chat(&mut state, member, bot, 6);
        let owner_chat = chat(&mut state, owner, bot, 7);
        let archived = page(&mut state, member, bot, member_chat, 8);
        state
            .apply_event_test(&event(
                EventKind::PageArchived,
                Author::User(owner),
                serde_json::json!({"page": archived, "bot": bot, "archived_by": owner}),
                9,
            ))
            .unwrap();
        assert_eq!(
            state.page_acl(archived),
            Some(&PageAcl {
                owner: member,
                access: PageAccess::OwnerOnly,
                source_chat: member_chat,
                bot,
                read_only: true,
            })
        );

        let transferred = page(&mut state, member, bot, member_chat, 10);
        state
            .apply_event_test(&event(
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
            .apply_event_test(&event(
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
            state.page_acl(transferred),
            Some(&PageAcl {
                owner,
                access: PageAccess::Space,
                source_chat: member_chat,
                bot,
                read_only: true,
            })
        );

        let group = Id::new();
        state
            .apply_event_test(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                13,
            ))
            .unwrap();
        let group_page = page(&mut state, owner, bot, group, 14);
        assert_eq!(
            state.page_acl(group_page).unwrap().access,
            PageAccess::Group
        );
        let deleted = page(&mut state, owner, bot, owner_chat, 15);
        state
            .apply_event_test(&event(
                EventKind::BotDeleted,
                Author::User(owner),
                serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
                16,
            ))
            .unwrap();
        assert!(state.page_acl(archived).is_some());
        assert!(state.page_acl(transferred).is_some());
        assert!(state.page(archived).is_some());
        assert!(state.page(transferred).is_some());
        assert!(state.page_acl(archived).unwrap().read_only);
        assert!(state.page_acl(transferred).unwrap().read_only);
        assert!(state.page_acl(deleted).is_none());
        assert!(state.page_acl(group_page).is_none());
        assert!(state.page(deleted).is_none());
        assert!(state.page(group_page).is_none());
    }

    #[test]
    fn user_removal_deletes_private_acls_and_transfers_shared_acls() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        state
            .apply_event_test(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        let member_chat = chat(&mut state, member, bot, 6);
        let private = page(&mut state, member, bot, member_chat, 7);
        let shared = page(&mut state, member, bot, member_chat, 8);
        let other_chat = chat(&mut state, owner, bot, 9);
        let other = page(&mut state, owner, bot, other_chat, 10);
        state
            .apply_event_test(&event(
                EventKind::PageAccessChanged,
                Author::User(member),
                serde_json::json!({
                    "page": shared,
                    "previous": {"kind": "owner_only"},
                    "access": {"kind": "space"},
                }),
                11,
            ))
            .unwrap();
        state
            .apply_event_test(&event(
                EventKind::UserRemoved,
                Author::User(member),
                serde_json::json!({"user": member, "owner": owner}),
                12,
            ))
            .unwrap();
        assert!(state.page_acl(private).is_none());
        assert!(state.page(private).is_none());
        assert_eq!(
            state.page_acl(shared),
            Some(&PageAcl {
                owner,
                access: PageAccess::Space,
                source_chat: member_chat,
                bot,
                read_only: true,
            })
        );
        assert!(state.page_record(shared).unwrap().view.read_only);
        assert_eq!(
            state.page_acl(other),
            Some(&PageAcl {
                owner,
                access: PageAccess::OwnerOnly,
                source_chat: other_chat,
                bot,
                read_only: false,
            })
        );
        assert!(state.page_record(other).is_some());
    }

    #[test]
    fn group_deletion_keeps_the_acl_but_removes_group_read_access() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        let group = Id::new();
        state
            .apply_event_test(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                5,
            ))
            .unwrap();
        state
            .apply_event_test(&event(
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
            .apply_event_test(&event(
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
            state.page_acl(page),
            Some(&PageAcl {
                owner,
                access: PageAccess::Group,
                source_chat: group,
                bot,
                read_only: false,
            })
        );
        assert!(state.page_readable(page, owner));
        assert!(!state.page_readable(page, member));
    }

    #[test]
    fn page_cold_delta_applies_to_the_snapshot_like_direct_replay() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut base = ReplayState::default();
        user(&mut base, owner, true, 1);
        user(&mut base, member, false, 2);
        add_bot(&mut base, owner, bot, 3);
        base.apply_event_test(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            5,
        ))
        .unwrap();
        let owner_chat = chat(&mut base, owner, bot, 6);
        let member_chat = chat(&mut base, member, bot, 7);
        let changed_page = page(&mut base, owner, bot, owner_chat, 8);
        let archived = page(&mut base, member, bot, member_chat, 9);
        let change = event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "page": changed_page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "people", "users": [member]},
            }),
            10,
        );
        let archive = event(
            EventKind::PageArchived,
            Author::User(owner),
            serde_json::json!({"page": archived, "bot": bot, "archived_by": owner}),
            11,
        );
        let snapshot = base.cold_snapshot();
        let mut hot = base.hot().clone();
        let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
        let mut direct = base.clone();
        for event in [&change, &archive] {
            apply_event(&mut hot, &mut cold, event).unwrap();
            direct.apply(event).unwrap();
        }
        let mut patched = snapshot;
        cold.into_delta().apply_to(&mut patched);
        let expected = direct.cold_snapshot();
        assert_eq!(patched.pages, expected.pages);
        assert_eq!(patched.page_acls, expected.page_acls);
        assert_eq!(
            patched.page_acls[&changed_page].access,
            PageAccess::People {
                users: vec![member]
            }
        );
        assert!(patched.page_acls[&archived].read_only);

        // The Hot State snapshot no longer serializes any cold collection.
        let encoded = serde_json::to_value(&direct.hot).unwrap();
        for field in ["pages", "page_acls", "tasks"] {
            assert!(
                encoded.get(field).is_none(),
                "State must not serialize cold field {field}"
            );
        }
    }

    /// A partial Page base still carries the complete ACL index. A Bot
    /// deletion reduced over it must emit the same delta as a direct apply on
    /// the complete State, including the Page tombstones the partial base
    /// lacks.
    #[test]
    fn bot_deletion_cascades_from_the_complete_acl_over_a_partial_page_base() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let survivor_bot = Id::new();
        let mut complete = ReplayState::default();
        user(&mut complete, owner, true, 1);
        user(&mut complete, member, false, 2);
        add_bot(&mut complete, owner, bot, 3);
        add_bot(&mut complete, owner, survivor_bot, 5);
        complete
            .apply_event_test(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                7,
            ))
            .unwrap();
        let owner_chat = chat(&mut complete, owner, bot, 8);
        let member_chat = chat(&mut complete, member, bot, 9);
        let survivor_chat = chat(&mut complete, owner, survivor_bot, 10);
        let group = Id::new();
        complete
            .apply_event_test(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                11,
            ))
            .unwrap();
        let deleted = page(&mut complete, owner, bot, owner_chat, 12);
        let group_page = page(&mut complete, owner, bot, group, 13);
        let archived = page(&mut complete, member, bot, member_chat, 14);
        complete
            .apply_event_test(&event(
                EventKind::PageArchived,
                Author::User(owner),
                serde_json::json!({"page": archived, "bot": bot, "archived_by": owner}),
                15,
            ))
            .unwrap();
        let survivor = page(&mut complete, owner, survivor_bot, survivor_chat, 16);
        let deletion = event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            17,
        );

        let mut direct = complete.clone();
        direct.apply(&deletion).unwrap();

        // Only the read-only archive's body is loaded: the deleted Pages are
        // absent from the base while the ACL index stays complete.
        let mut snapshot = complete.cold_snapshot();
        snapshot.pages.retain(|page, _| *page == archived);
        let mut hot = complete.hot().clone();
        let mut cold = ColdStore::from_snapshot(snapshot, ReadSet::all());
        apply_event(&mut hot, &mut cold, &deletion).unwrap();
        let snapshot = cold.snapshot();
        let delta = cold.into_delta();

        assert_eq!(&hot, direct.hot());
        assert!(snapshot.pages.contains_key(&archived));
        assert!(!snapshot.page_acls.contains_key(&deleted));
        assert!(!snapshot.page_acls.contains_key(&group_page));
        assert!(snapshot.page_acls[&archived].read_only);
        // Another Bot's Page ACL is not part of the cascade.
        assert_eq!(snapshot.page_acls[&survivor].bot, survivor_bot);
        let mut patched = complete.cold_snapshot();
        delta.apply_to(&mut patched);
        let expected = direct.cold_snapshot();
        assert_eq!(patched.pages, expected.pages);
        assert_eq!(patched.page_acls, expected.page_acls);
        assert!(!patched.pages.contains_key(&deleted));
        assert!(!patched.pages.contains_key(&group_page));
        assert!(patched.pages.contains_key(&archived));
        assert!(patched.pages.contains_key(&survivor));
        assert!(
            delta.pages.changes.iter().any(|(page, change)| {
                *page == deleted && matches!(change, Change::Delete { .. })
            })
        );
        assert!(delta.pages.changes.iter().any(|(page, change)| {
            *page == group_page && matches!(change, Change::Delete { .. })
        }));
        assert!(
            !delta
                .pages
                .changes
                .iter()
                .any(|(page, _)| *page == archived)
        );
        assert!(
            !delta
                .page_acls
                .changes
                .iter()
                .any(|(page, _)| { *page == archived || *page == survivor })
        );
    }

    /// A departing User's private Page bodies may be unloaded, but their ACLs
    /// still prove the deletion; the transferable Page must be loaded because
    /// the event rewrites its record.
    #[test]
    fn user_removal_cascades_from_the_complete_acl_over_a_partial_page_base() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut complete = ReplayState::default();
        user(&mut complete, owner, true, 1);
        user(&mut complete, member, false, 2);
        add_bot(&mut complete, owner, bot, 3);
        complete
            .apply_event_test(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        let member_chat = chat(&mut complete, member, bot, 6);
        let owner_chat = chat(&mut complete, owner, bot, 7);
        let private = page(&mut complete, member, bot, member_chat, 8);
        let shared = page(&mut complete, member, bot, member_chat, 9);
        complete
            .apply_event_test(&event(
                EventKind::PageAccessChanged,
                Author::User(member),
                serde_json::json!({
                    "page": shared,
                    "previous": {"kind": "owner_only"},
                    "access": {"kind": "space"},
                }),
                10,
            ))
            .unwrap();
        let other = page(&mut complete, owner, bot, owner_chat, 11);
        let removal = event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            12,
        );

        let mut direct = complete.clone();
        direct.apply(&removal).unwrap();

        let mut snapshot = complete.cold_snapshot();
        snapshot.pages.retain(|page, _| *page == shared);
        let mut hot = complete.hot().clone();
        let mut cold = ColdStore::from_snapshot(snapshot, ReadSet::all());
        apply_event(&mut hot, &mut cold, &removal).unwrap();
        let snapshot = cold.snapshot();
        let delta = cold.into_delta();

        assert_eq!(&hot, direct.hot());
        assert!(!snapshot.page_acls.contains_key(&private));
        assert_eq!(snapshot.page_acls[&shared].owner, owner);
        assert!(snapshot.page_acls[&shared].read_only);
        assert_eq!(snapshot.page_acls[&other].owner, owner);
        let mut patched = complete.cold_snapshot();
        delta.apply_to(&mut patched);
        let expected = direct.cold_snapshot();
        assert_eq!(patched.pages, expected.pages);
        assert_eq!(patched.page_acls, expected.page_acls);
        assert!(!patched.pages.contains_key(&private));
        assert!(!patched.page_acls.contains_key(&private));
        assert_eq!(patched.pages[&shared].view.owner, owner);
        assert!(patched.pages[&shared].view.read_only);
        assert_eq!(patched.page_acls[&shared].owner, owner);
        assert!(patched.page_acls[&shared].read_only);
        assert!(patched.pages.contains_key(&other));
        assert_eq!(patched.page_acls[&other].owner, owner);
    }

    #[test]
    fn user_removal_fails_closed_when_a_shared_page_record_is_missing() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut complete = ReplayState::default();
        user(&mut complete, owner, true, 1);
        user(&mut complete, member, false, 2);
        add_bot(&mut complete, owner, bot, 3);
        complete
            .apply_event_test(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        let member_chat = chat(&mut complete, member, bot, 6);
        let private = page(&mut complete, member, bot, member_chat, 7);
        let shared = page(&mut complete, member, bot, member_chat, 8);
        complete
            .apply_event_test(&event(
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
        let removal = event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            10,
        );

        let mut snapshot = complete.cold_snapshot();
        snapshot.pages.clear();
        let mut hot = complete.hot().clone();
        let mut cold = ColdStore::from_snapshot(snapshot, ReadSet::all());
        assert!(apply_event(&mut hot, &mut cold, &removal).is_err());
        let delta = cold.clone().into_delta();
        assert!(delta.pages.changes.is_empty());
        assert!(delta.page_acls.changes.is_empty());
        assert_eq!(cold.page_acl_value(&shared).unwrap().owner, member);
        assert_eq!(cold.page_acl_value(&private).unwrap().owner, member);
    }

    #[test]
    fn a_public_link_is_validated_against_its_owner_and_changes_no_state() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        user(&mut state, member, false, 2);
        add_bot(&mut state, owner, bot, 3);
        let chat = chat(&mut state, owner, bot, 5);
        let page = page(&mut state, owner, bot, chat, 6);
        let digest = "ab".repeat(32);
        let before = state.cold_snapshot();
        for seq in 10..=11 {
            state
                .apply_event_test(&event(
                    EventKind::PagePublicLinkEnabled,
                    Author::User(owner),
                    serde_json::json!({"page": page, "token_hash": digest}),
                    seq,
                ))
                .unwrap();
        }
        // Enabling twice changes nothing the reducer keeps: the link lives in
        // the projection, which the event stream alone rebuilds.
        state
            .apply_event_test(&event(
                EventKind::PagePublicLinkRevoked,
                Author::User(owner),
                serde_json::json!({"page": page, "token_hash": digest}),
                12,
            ))
            .unwrap();
        let after = state.cold_snapshot();
        assert_eq!(after.pages, before.pages);
        assert_eq!(after.page_acls, before.page_acls);

        for kind in [
            EventKind::PagePublicLinkEnabled,
            EventKind::PagePublicLinkRevoked,
        ] {
            let data = serde_json::json!({"page": page, "token_hash": digest});
            let other = state
                .apply_event_test(&event(kind, Author::User(member), data.clone(), 13))
                .err();
            assert!(
                other
                    .as_deref()
                    .is_some_and(|error| error.contains("only a Page's owner")),
                "{kind:?}: {other:?}"
            );
            let bot_authored = EventDraft::new(kind, Author::Bot(bot), data.clone());
            assert!(
                bot_authored
                    .validate()
                    .is_err_and(|error| matches!(error, EventDataError::Author)),
                "{kind:?}: a Bot never manages a public link"
            );
            let missing = state
                .apply_event_test(&event(
                    kind,
                    Author::User(owner),
                    serde_json::json!({"page": Id::new(), "token_hash": digest}),
                    14,
                ))
                .err();
            assert!(
                missing
                    .as_deref()
                    .is_some_and(|error| error.contains("must exist")),
                "{kind:?}: {missing:?}"
            );
            let bad_token = state.apply_event_test(&event(
                kind,
                Author::User(owner),
                serde_json::json!({"page": page, "token_hash": "AB".repeat(32)}),
                15,
            ));
            assert!(
                bad_token.is_err(),
                "{kind:?}: an uppercase digest is refused"
            );
        }
    }

    #[test]
    fn a_page_read_outside_the_read_set_reports_not_loaded() {
        let owner = Id::new();
        let bot = Id::new();
        let mut base = ReplayState::default();
        user(&mut base, owner, true, 1);
        add_bot(&mut base, owner, bot, 2);
        let chat = chat(&mut base, owner, bot, 4);
        let page = page(&mut base, owner, bot, chat, 5);
        let snapshot = base.cold_snapshot();
        let mut cold = ColdStore::from_snapshot(snapshot, ReadSet::default());
        let renamed = event(
            EventKind::PageRenamed,
            Author::User(owner),
            serde_json::json!({"page": page, "title": "Renamed"}),
            6,
        );
        assert_eq!(
            apply_event(&mut State::default(), &mut cold, &renamed),
            Err(format!("reducer read set omitted Pages {page:?}")),
            "a reducer Page read outside the cold read set reports NotLoaded"
        );
    }

    #[test]
    fn page_created_saved_and_deleted_read_your_writes_in_one_batch() {
        let owner = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        add_bot(&mut state, owner, bot, 2);
        let chat = chat(&mut state, owner, bot, 4);
        let page = page(&mut state, owner, bot, chat, 5);
        state
            .apply_event_test(&acted(
                EventKind::PageSaved,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "page": page,
                    "version": 1,
                    "media_type": "text/html",
                    "size": 5,
                    "sha256": "b".repeat(64),
                }),
                6,
            ))
            .unwrap();
        let record = state.page_record(page).expect("the Page");
        assert_eq!(record.view.current_version, 1);
        assert!(record.versions.contains_key(&1));
        state
            .apply_event_test(&event(
                EventKind::PageDeleted,
                Author::User(owner),
                serde_json::json!({"page": page, "access": {"kind": "owner_only"}}),
                7,
            ))
            .unwrap();
        assert!(state.page(page).is_none());
        assert!(state.page_acl(page).is_none());
        assert!(state.page_record(page).is_none());
    }

    #[test]
    fn a_rejected_page_event_rolls_back_its_cold_writes() {
        let owner = Id::new();
        let bot = Id::new();
        let mut state = ReplayState::default();
        user(&mut state, owner, true, 1);
        add_bot(&mut state, owner, bot, 2);
        let chat = chat(&mut state, owner, bot, 4);
        let page = page(&mut state, owner, bot, chat, 5);
        state
            .apply_event_test(&event(
                EventKind::PageRenamed,
                Author::User(owner),
                serde_json::json!({"page": page, "title": "Renamed"}),
                6,
            ))
            .unwrap();
        assert_eq!(state.page(page).unwrap().title, "Renamed");
        let rejected = state.apply_event_test(&acted(
            EventKind::PageSaved,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "version": 9,
                "media_type": "text/html",
                "size": 5,
                "sha256": "b".repeat(64),
            }),
            7,
        ));
        assert!(rejected.is_err());
        assert_eq!(
            state.page(page).unwrap().title,
            "Renamed",
            "a rejected Page event rolls back its cold writes"
        );
    }

    #[test]
    fn overlay_page_reads_are_gated_by_the_cold_read_set() {
        let owner = Id::new();
        let bot = Id::new();
        let mut base = ReplayState::default();
        user(&mut base, owner, true, 1);
        add_bot(&mut base, owner, bot, 2);
        let chat = chat(&mut base, owner, bot, 4);
        let page = page(&mut base, owner, bot, chat, 5);
        let snapshot = base.cold_snapshot();
        let cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::default());
        assert!(matches!(cold.page(&page), Lookup::NotLoaded(_)));
        let cold = ColdStore::from_snapshot(snapshot, ReadSet::default().with_page(page));
        assert!(matches!(cold.page(&page), Lookup::Loaded(_)));
        // The overlay itself keeps no Page collection; its hot reads live on
        // without a batch read set.
        let hot = base.hot().clone();
        let overlay = OverlayState::new(&hot);
        assert!(overlay.run(&Id::new()).is_none());
    }
}
