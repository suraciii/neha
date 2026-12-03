//! Which Bots a Message names and which Users it addresses.
//!
//! A Chat names its one Bot. A Group resolves its addresses from the Members
//! the caller named, the names or `@all` in the text, the Message a Reply
//! answers, and the Bots subscribed to every new Thread. The rules are pure
//! reads of the projection; recording the Message is the caller's job.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{Author, GroupBotSubscription, GroupMemberRef};
use neha::surface::MessageSend;

use crate::state::{GroupMemberView, State};

use super::Error;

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

    Ok(resolve_group_addresses(state, &view.members, view.public(), text, &[], false)?.mentions)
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
        view.public(),
        &arguments.text,
        &arguments.mentions,
        arguments.all_bots,
    )?;
    let GroupAddresses {
        mut bots,
        mut mentions,
        all_bots,
    } = addresses;
    let explicit_bot = !bots.is_empty() || all_bots;
    if !explicit_bot
        && mentions.is_empty()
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
    if bots.is_empty() && !all_bots && mentions.is_empty() {
        if let Some(reply) = arguments.reply_to {
            let thread = state
                .messages
                .iter()
                .find(|message| message.id == reply && message.chat == group)
                .and_then(|message| message.thread_id);
            if let Some(thread) = thread
                && let Some(view) = state.thread(group, thread)
            {
                let mut participants = view
                    .participants
                    .iter()
                    .filter_map(|author| match author {
                        Author::Bot(id) => Some(*id),
                        Author::User(_) => None,
                    })
                    .collect::<Vec<_>>();
                participants.sort_unstable();
                participants.dedup();
                if participants.len() == 1
                    && state
                        .bot_role(group, participants[0])
                        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                {
                    bots.push(participants[0]);
                }
            }
        } else if mentions.is_empty() {
            for member in &view.members {
                if let GroupMemberRef::Bot { id } = member.member
                    && state.bot_subscription(group, id) == Some(GroupBotSubscription::NewThreads)
                {
                    bots.push(id);
                }
            }
        }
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
    public: bool,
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
            .find(|member| member.id() == *id);
        match member {
            Some(member) => {
                mentions.push(*id);
                if let GroupMemberRef::Bot { id } = member {
                    bots.push(id);
                }
            }
            None if public && state.users.contains_key(id) => mentions.push(*id),
            None => {
                return Err(Error::invalid_argument(
                    "a mention must name a Group member",
                ));
            }
        }
    }
    if all_bots {
        for member in members {
            if let GroupMemberRef::Bot { id } = member.member {
                bots.push(id);
            }
        }
    }
    let mut addressable = members
        .iter()
        .map(|member| member.member)
        .collect::<Vec<_>>();
    if public {
        for user in state.users.keys() {
            addressable.push(GroupMemberRef::User { id: *user });
        }
    }
    let mut names = BTreeMap::<String, Vec<GroupMemberRef>>::new();
    for member in addressable {
        if let Some(name) = group_member_name(state, member) {
            let named = names.entry(name).or_default();
            if !named.contains(&member) {
                named.push(member);
            }
        }
    }
    for (name, members) in names {
        if name == "all" {
            continue;
        }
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
        if members.len() != 1 {
            continue;
        }
        let member = members[0];
        mentions.push(member.id());
        if let GroupMemberRef::Bot { id } = member {
            bots.push(id);
        }
    }
    if text
        .match_indices("@all")
        .any(|(at, text)| mention_at(text, at, text.len()))
    {
        all_bots = true;
        for member in members {
            if let GroupMemberRef::Bot { id } = member.member {
                bots.push(id);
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
