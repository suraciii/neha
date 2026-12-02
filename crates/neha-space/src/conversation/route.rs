//! Which Bots a Message names and which Users it addresses.
//!
//! A Chat names its one Bot. A Group resolves its addresses from the Members
//! the caller named, the names or `@all` in the text, the Message a Reply
//! answers, and the Bots whose response mode answers everything. The rules are
//! pure reads of the projection; recording the Message is the caller's job.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{Author, GroupMemberRef};
use neha::surface::MessageSend;

use crate::state::{GroupMemberView, State};

use super::Error;
use super::access::require_group_bot_access;

/// The parsed Bot targets and visible addresses of a Group Message.
struct GroupAddresses {
    bots: Vec<Id>,
    mentions: Vec<Id>,
    all_bots: bool,
}

/// The Bot targets and visible addresses a routed Group Message resolves to.
pub(crate) struct GroupRoute {
    /// The Bots the Message is addressed to.
    ///
    /// A parsed address is in identifier order. A reply fallback then
    /// appends its one target, and a response-mode fallback appends every
    /// matching member in membership order, as they always have.
    pub(crate) bots: Vec<Id>,
    /// The User or Bot members the Message explicitly addresses.
    pub(crate) mentions: Vec<Id>,
    /// Whether the address is every Bot in the Group.
    pub(crate) all_bots: bool,
}

/// Parses the mentions a Bot writes in a Group Message.
pub(crate) fn resolve_message_mentions(
    state: &State,
    group: Id,
    text: &str,
) -> Result<Vec<Id>, Error> {
    let view = state
        .groups
        .get(&group)
        .ok_or_else(|| Error::not_found("no such Group"))?;

    Ok(resolve_group_addresses(state, &view.members, text, &[], false)?.mentions)
}

/// Resolves the Bots a Group Message names and the Users it addresses.
pub(crate) fn resolve_group_route(
    state: &State,
    group: Id,
    account: Id,
    arguments: &MessageSend,
) -> Result<GroupRoute, Error> {
    let view = state
        .reads_group(group, account)
        .ok_or_else(|| Error::not_found("no such Group"))?;
    let addresses = resolve_group_addresses(
        state,
        &view.members,
        &arguments.text,
        &arguments.mentions,
        arguments.all_bots,
    )?;
    let GroupAddresses {
        mut bots,
        mut mentions,
        all_bots,
    } = addresses;
    if mentions.is_empty()
        && !all_bots
        && let Some(reply) = arguments.reply_to
    {
        let replied = state
            .messages
            .iter()
            .find(|message| message.id == reply && message.chat == group)
            .expect("the Reply was checked before routing");
        if let Author::Bot(id) = replied.author
            && view
                .members
                .iter()
                .any(|member| matches!(member.member, GroupMemberRef::Bot { id: bot } if bot == id))
        {
            mentions.push(id);
            bots.push(id);
        }
    }
    if mentions.is_empty() && !all_bots {
        for member in &view.members {
            if let GroupMemberRef::Bot { id } = member.member
                && state
                    .bots
                    .get(&id)
                    .is_some_and(|bot| bot.response_mode == neha::surface::BotResponseMode::All)
            {
                bots.push(id);
            }
        }
    }
    for bot in &bots {
        require_group_bot_access(state, *bot, account)?;
    }

    Ok(GroupRoute {
        bots,
        mentions,
        all_bots,
    })
}

fn resolve_group_addresses(
    state: &State,
    members: &[GroupMemberView],
    text: &str,
    structured_mentions: &[Id],
    mut all_bots: bool,
) -> Result<GroupAddresses, Error> {
    let mut bots = Vec::new();
    let mut mentions = Vec::new();
    for id in structured_mentions {
        let member = members
            .iter()
            .map(|member| member.member)
            .find(|member| member.id() == *id)
            .ok_or_else(|| Error::invalid_argument("a mention must name a Group member"))?;
        mentions.push(*id);
        if let GroupMemberRef::Bot { id } = member {
            bots.push(id);
        }
    }
    if all_bots {
        for member in members {
            if let GroupMemberRef::Bot { id } = member.member {
                bots.push(id);
            }
        }
    }
    let mut names = BTreeMap::<String, Vec<GroupMemberRef>>::new();
    for member in members {
        if let Some(name) = group_member_name(state, member.member) {
            names.entry(name).or_default().push(member.member);
        }
    }
    let mut named_all = false;
    for (name, members) in names {
        let needle = format!("@{name}");
        let mut found = false;
        for (at, _) in text.match_indices(&needle) {
            if mention_at(text, at, needle.len()) {
                found = true;
                break;
            }
        }
        if !found {
            continue;
        }
        if name == "all" {
            named_all = true;
        }
        if members.len() != 1 {
            continue;
        }
        let member = members[0];
        mentions.push(member.id());
        if let GroupMemberRef::Bot { id } = member {
            bots.push(id);
        }
    }
    if !named_all
        && text
            .match_indices("@all")
            .any(|(at, text)| mention_at(text, at, text.len()))
    {
        all_bots = true;
        for member in members {
            match member.member {
                GroupMemberRef::Bot { id } => bots.push(id),
                // The parsed address also names every User for notification
                // delivery; push never rescans the Message text.
                GroupMemberRef::User { id } => mentions.push(id),
            }
        }
    }
    bots.sort_unstable();
    bots.dedup();
    mentions.sort_unstable();
    mentions.dedup();

    Ok(GroupAddresses {
        bots,
        mentions,
        all_bots,
    })
}

fn group_member_name(state: &State, member: GroupMemberRef) -> Option<String> {
    match member {
        GroupMemberRef::User { id } => state.users.get(&id).map(|user| user.display_name.clone()),
        GroupMemberRef::Bot { id } => state.bots.get(&id).map(|bot| bot.name.clone()),
    }
}

fn mention_at(text: &str, at: usize, len: usize) -> bool {
    let before = text[..at].chars().next_back();
    let after = text[at + len..].chars().next();
    !before.is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '@'))
        && !after.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
}
