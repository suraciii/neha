//! The Chat, Group, Message, and File commands.
//!
//! A write handler validates the caller and records the conversation's
//! events; a read handler projects what that caller may see. Dispatch, the
//! Run and Bot shells, and shared record/replay helpers stay in the parent
//! module.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, FileAdded, GroupMemberRef};
use neha::seq::Seq;
use neha::surface::{
    FileSummary, GroupCreate, MessageSend, MessageSendResult, MessageSendStatus, QueuedRun,
};
use serde_json::{Value, json};

use crate::blobs::Blobs;
use crate::identity::Account;
use crate::server::ApiError;
use crate::state::{
    ChatStatus, ChatView, ConversationView, GroupMemberView, QuestionView, RunStatus, RunView,
    State,
};
use crate::store::Store;

use super::{
    CommandContext, FileUpload, Outcome, RESULT_QUEUED, append, append_confirming,
    can_use_bot_or_not_found, existing, existing_outcome, json_error, preflight, preflight_bot,
    read, recorded_outcome, replay_owned, stop_end_events, store_error,
};

pub(super) fn require_group_bot_access(state: &State, bot: Id, user: Id) -> Result<(), ApiError> {
    let bot_view = state
        .bots
        .get(&bot)
        .ok_or_else(|| ApiError::invalid_argument(format!("no such Bot: {bot}")))?;
    if !bot_view.access.allows(bot_view.owner, user) {
        let user_name = state
            .users
            .get(&user)
            .map_or_else(|| user.to_string(), |user| user.display_name.clone());
        return Err(ApiError::invalid_argument(format!(
            "{user_name} cannot use {} yet",
            bot_view.name
        )));
    }
    Ok(())
}

/// Creates a Group and its initial membership in one transaction.
pub(super) async fn group_create(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: GroupCreate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _decisions = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if arguments.name.is_empty()
        || arguments.name.len() > 80
        || arguments.name.chars().any(char::is_control)
    {
        return Err(ApiError::invalid_argument("a Group needs a bounded name"));
    }
    let mut users = arguments.users;
    users.retain(|user| *user != account.id);
    users.sort_unstable();
    users.dedup();
    let mut bots = arguments.bots;
    bots.sort_unstable();
    bots.dedup();
    if bots.len() > 10 {
        return Err(ApiError::invalid_argument("a Group holds at most ten Bots"));
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        for user in std::iter::once(&account.id).chain(users.iter()) {
            if !state.users.contains_key(user) {
                return Err(ApiError::invalid_argument(format!("no such User: {user}")));
            }
            for bot in &bots {
                require_group_bot_access(&state, *bot, *user)?;
            }
        }
    }
    let group = Id::new();
    let mut drafts = vec![EventDraft::new(
        EventKind::GroupCreated,
        Author::User(account.id),
        json!({"group": group, "owner": account.id, "name": arguments.name}),
    )];
    for user in users {
        drafts.push(EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(account.id),
            json!({
                "group": group,
                "member": {"kind": "user", "id": user},
                "added_by": account.id,
            }),
        ));
    }
    for bot in bots {
        drafts.push(EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(account.id),
            json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": account.id,
            }),
        ));
    }
    let result = json!({"group": group, "created": true, "user": account.id});
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Adds one User or Bot to a Group.
pub(super) async fn group_member_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    member: GroupMemberRef,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _decisions = context.approvals.lock().await;
    let _group = context.groups.lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if view.members.iter().any(|added| added.member == member) {
            return Err(ApiError::invalid_argument(
                "the member already belongs to the Group",
            ));
        }
        match member {
            GroupMemberRef::User { id } => {
                if view.owner != account.id {
                    return Err(ApiError::forbidden("only the Group Owner adds a User"));
                }
                if !state.users.contains_key(&id) {
                    return Err(ApiError::invalid_argument(format!("no such User: {id}")));
                }
                for added in &view.members {
                    if let GroupMemberRef::Bot { id: bot } = added.member
                        && let Err(error) = require_group_bot_access(&state, bot, id)
                    {
                        return Err(error);
                    }
                }
            }
            GroupMemberRef::Bot { id } => {
                require_group_bot_access(&state, id, account.id)?;
                if view
                    .members
                    .iter()
                    .filter(|added| matches!(added.member, GroupMemberRef::Bot { .. }))
                    .count()
                    >= 10
                {
                    return Err(ApiError::invalid_argument("a Group holds at most ten Bots"));
                }
                for added in &view.members {
                    if let GroupMemberRef::User { id: user } = added.member
                        && let Err(error) = require_group_bot_access(&state, id, user)
                    {
                        return Err(error);
                    }
                }
            }
        }
    }
    let draft = EventDraft::new(
        EventKind::GroupMemberAdded,
        Author::User(account.id),
        json!({"group": group, "member": member, "added_by": account.id}),
    );
    let result = json!({"group": group, "user": account.id});
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one Group member and ends the work that member held in the Group.
pub(super) async fn group_member_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    member: GroupMemberRef,
) -> Result<Outcome, ApiError> {
    remove_group_member(
        context,
        account,
        command_id,
        fingerprint,
        group,
        member,
        false,
    )
    .await
}

/// Leaves a Group and ends only the caller's work there.
pub(super) async fn group_leave(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
) -> Result<Outcome, ApiError> {
    remove_group_member(
        context,
        account,
        command_id,
        fingerprint,
        group,
        GroupMemberRef::User { id: account.id },
        true,
    )
    .await
}

async fn remove_group_member(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    member: GroupMemberRef,
    self_leave: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _decisions = context.approvals.lock().await;
    let _group = context.groups.lock_many(&[group]).await;
    let bots = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_owner = match member {
            GroupMemberRef::Bot { id } => state.bots.get(&id).map(|bot| bot.owner == account.id),
            GroupMemberRef::User { .. } => Some(false),
        };
        let view = state
            .groups
            .get(&group)
            .filter(|_| bot_owner.unwrap_or(false) || state.user_in_group(group, account.id))
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        let removed = view
            .members
            .iter()
            .find(|added| added.member == member)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Group member"))?;
        match member {
            GroupMemberRef::User { id } => {
                if self_leave {
                    if id != account.id || view.owner == account.id {
                        return Err(ApiError::forbidden(
                            "only a non-owner member leaves a Group",
                        ));
                    }
                } else if view.owner != account.id || id == view.owner {
                    return Err(ApiError::forbidden("only the Group Owner removes a User"));
                }
            }
            GroupMemberRef::Bot { id } => {
                let bot = state
                    .bots
                    .get(&id)
                    .ok_or_else(|| ApiError::not_found("no such Bot"))?;
                if view.owner != account.id
                    && removed.added_by != Some(account.id)
                    && bot.owner != account.id
                {
                    return Err(ApiError::forbidden("this User cannot remove the Group Bot"));
                }
            }
        }
        let mut bots = view
            .members
            .iter()
            .filter_map(|added| match added.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            })
            .collect::<Vec<_>>();
        if let GroupMemberRef::Bot { id } = member {
            bots.retain(|bot| *bot == id);
        }
        bots.sort_unstable();
        bots.dedup();
        bots
    };
    let mut admits = Vec::new();
    for bot in &bots {
        admits.push(context.runs.admit(*bot).await);
    }
    let mut gates = Vec::new();
    for bot in &bots {
        gates.push(context.runs.gate(*bot).await);
    }
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let mut drafts = Vec::new();
    let mut confirmations = Vec::new();
    let runs = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .chat_active_runs(group)
            .into_iter()
            .filter(|run| match member {
                GroupMemberRef::User { id } => run.acting == id,
                GroupMemberRef::Bot { id } => run.bot == id,
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    for run in runs {
        let (mut ended, confirmation) = stop_end_events(context, &run)?;
        if run.settles_command {
            confirmations.push((run.command, confirmation));
        }
        drafts.append(&mut ended);
    }
    drafts.push(EventDraft::new(
        EventKind::GroupMemberRemoved,
        Author::User(account.id),
        json!({"group": group, "member": member, "removed_by": account.id}),
    ));
    let result = json!({"group": group, "user": account.id});
    let appended = append_confirming(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        confirmations,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Deletes a Group and ends every Run and waiting request in it.
pub(super) async fn group_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _decisions = context.approvals.lock().await;
    let _group = context.groups.lock_many(&[group]).await;
    let (bots, members) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))?;
        if view.owner != account.id {
            return Err(ApiError::forbidden("only the Group Owner deletes a Group"));
        }
        let mut bots = view
            .members
            .iter()
            .filter_map(|member| match member.member {
                GroupMemberRef::Bot { id } => Some(id),
                GroupMemberRef::User { .. } => None,
            })
            .collect::<Vec<_>>();
        bots.sort_unstable();
        bots.dedup();
        let mut members = view
            .members
            .iter()
            .filter_map(|member| match member.member {
                GroupMemberRef::User { id } => Some(id),
                GroupMemberRef::Bot { .. } => None,
            })
            .collect::<Vec<_>>();
        members.sort_unstable();
        (bots, members)
    };
    let mut admits = Vec::new();
    for bot in &bots {
        admits.push(context.runs.admit(*bot).await);
    }
    let mut gates = Vec::new();
    for bot in &bots {
        gates.push(context.runs.gate(*bot).await);
    }
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let runs = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .chat_active_runs(group)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut drafts = Vec::new();
    let mut confirmations = Vec::new();
    for run in runs {
        let (mut ended, confirmation) = stop_end_events(context, &run)?;
        if run.settles_command {
            confirmations.push((run.command, confirmation));
        }
        drafts.append(&mut ended);
    }
    drafts.push(EventDraft::new(
        EventKind::GroupDeleted,
        Author::User(account.id),
        json!({"group": group, "deleted_by": account.id, "members": members}),
    ));
    let result = json!({"group": group, "deleted": true, "user": account.id});
    let appended = append_confirming(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        confirmations,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Opens the caller's Chat with a Bot, creating it on first open.
///
/// Only a User the Bot allows may open one. A Chat the record already holds is
/// answered as it is, so the command is idempotent across retries.
pub(super) async fn chat_open(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    // A retried command answers only while the Bot still lets the User use it:
    // taking access away takes the answer, including one the record already
    // holds.
    can_use_bot_or_not_found(context, bot, account.id)?;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if let Some(outcome) = open_chat_outcome(context, account, bot).await? {
        context
            .store
            .record_command_result(command_id, fingerprint, outcome.result.clone())
            .await
            .map_err(store_error)?;
        return Ok(outcome);
    }
    // The Bot's admit lock serializes two opens of the same Bot, so two
    // command ids cannot record two Chats for one User and Bot. A sharing
    // change takes the same lock, so the access checked here is the one the
    // replay and the create run under.
    let _admit = context.runs.admit(bot).await;
    can_use_bot_or_not_found(context, bot, account.id)?;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if let Some(outcome) = open_chat_outcome(context, account, bot).await? {
        context
            .store
            .record_command_result(command_id, fingerprint, outcome.result.clone())
            .await
            .map_err(store_error)?;
        return Ok(outcome);
    }
    let chat = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        Id::new()
    };
    let view = ChatView {
        id: chat,
        owner: account.id,
        bot,
        status: ChatStatus::Idle,
        active_run: None,
        plan: None,
        waiting: None,
    };
    let result = json!({"chat": view, "user": account.id, "created": true});
    let draft = EventDraft::new(
        EventKind::ChatCreated,
        Author::User(account.id),
        json!({"chat": chat, "owner": account.id, "bot": bot}),
    );
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Answers a `chat_open` with the Chat a User already has, without a record.
async fn open_chat_outcome(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
) -> Result<Option<Outcome>, ApiError> {
    let chat = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        // A Chat answers only while its Bot still lets the User use it:
        // revoking the sharing hides the Chat at once.
        state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        state.chat_with(bot, account.id).cloned()
    };
    let Some(chat) = chat else {
        return Ok(None);
    };

    Ok(Some(Outcome {
        committed: None,
        result: json!({"chat": chat, "user": account.id, "created": false}),
        queued: Vec::new(),
        events: Vec::new(),
    }))
}

/// Returns the directory a run named, in the form the Space records.
///
/// The directory must be absolute and inside no `..` climb, so the directory
/// a card shows and a Computer grants is the directory the owner named.
/// Repeated separators and `.` components fold away.
fn working_directory(cwd: &str) -> Result<String, ApiError> {
    neha::folder::normalize_folder(cwd).map_err(|error| match error {
        neha::folder::FolderError::Empty => {
            ApiError::invalid_argument("a working directory cannot be empty")
        }
        neha::folder::FolderError::Relative => {
            ApiError::invalid_argument("a working directory must be an absolute path")
        }
        neha::folder::FolderError::ParentDir => {
            ApiError::invalid_argument("a working directory cannot contain `..`")
        }
        neha::folder::FolderError::Nul => {
            ApiError::invalid_argument("a working directory cannot contain NUL")
        }
    })
}

/// The parsed Bot targets and visible addresses of a Group Message.
struct GroupAddresses {
    bots: Vec<Id>,
    mentions: Vec<Id>,
    all_bots: bool,
}

/// The Bot targets and visible addresses a routed Group Message resolves to.
struct GroupRoute {
    bots: Vec<Id>,
    mentions: Vec<Id>,
    all_bots: bool,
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

fn resolve_group_addresses(
    state: &State,
    members: &[GroupMemberView],
    text: &str,
    structured_mentions: &[Id],
    mut all_bots: bool,
) -> Result<GroupAddresses, ApiError> {
    let mut bots = Vec::new();
    let mut mentions = Vec::new();
    for id in structured_mentions {
        let member = members
            .iter()
            .map(|member| member.member)
            .find(|member| member.id() == *id)
            .ok_or_else(|| ApiError::invalid_argument("a mention must name a Group member"))?;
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

/// Parses the mentions a Bot writes in a Group Message.
pub(super) fn resolve_message_mentions(
    state: &State,
    group: Id,
    text: &str,
) -> Result<Vec<Id>, ApiError> {
    let view = state
        .groups
        .get(&group)
        .ok_or_else(|| ApiError::not_found("no such Group"))?;
    Ok(resolve_group_addresses(state, &view.members, text, &[], false)?.mentions)
}

fn resolve_group_route(
    state: &State,
    group: Id,
    account: Id,
    arguments: &MessageSend,
) -> Result<GroupRoute, ApiError> {
    let view = state
        .reads_group(group, account)
        .ok_or_else(|| ApiError::not_found("no such Group"))?;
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

fn pending_question_candidates(
    state: &State,
    chat: Id,
    account: Id,
) -> Vec<(QuestionView, RunView)> {
    let mut candidates: Vec<(QuestionView, RunView)> = state
        .questions_in(chat)
        .into_iter()
        .filter(|question| {
            question.acting == account
                && question.pending()
                && state.can_use_bot(question.bot, account).is_some()
        })
        .filter_map(|question| {
            let run = state.runs.get(&question.run)?;
            (run.status == RunStatus::Waiting && run.question == Some(question.question))
                .then(|| (question.clone(), run.clone()))
        })
        .collect();
    candidates.sort_by_key(|(question, _)| question.seq);
    candidates
}

pub(super) async fn message_send(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: MessageSend,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        let sender = record
            .result
            .as_ref()
            .and_then(|result| result.get("sender"))
            .and_then(Value::as_str)
            .and_then(|sender| sender.parse::<Id>().ok());
        if sender.is_some() {
            if sender != Some(account.id) {
                return Err(ApiError::idempotency_conflict(
                    "the command belongs to another Account",
                ));
            }
            return existing_outcome(context.store, command_id, record).await;
        }
        context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .reads_chat(arguments.chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
        return existing_outcome(context.store, command_id, record).await;
    }
    if arguments.file.is_none() && arguments.text.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Message needs text or a File"));
    }
    let is_group = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .groups
        .contains_key(&arguments.chat);
    if is_group && arguments.cwd.is_some() {
        return Err(ApiError::invalid_argument(
            "a Group send cannot name a working directory yet",
        ));
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_conversation(arguments.chat, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    if is_group && let Some(file) = arguments.file {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state
            .files
            .iter()
            .any(|view| view.id == file && view.chat == arguments.chat)
        {
            return Err(ApiError::invalid_argument(
                "a Group File must belong to the same Group",
            ));
        }
    }
    if !is_group && (!arguments.mentions.is_empty() || arguments.all_bots) {
        return Err(ApiError::invalid_argument(
            "a Chat send names no Group address",
        ));
    }
    if let Some(reply) = arguments.reply_to {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state
            .messages
            .iter()
            .all(|message| message.id != reply || message.chat != arguments.chat)
        {
            return Err(ApiError::invalid_argument(
                "a Reply must name a Message in the same Conversation",
            ));
        }
    }
    let cwd = match arguments
        .cwd
        .as_ref()
        .map(|cwd| cwd.trim())
        .filter(|cwd| !cwd.is_empty())
    {
        Some(cwd) => Some(working_directory(cwd)?),
        None => None,
    };
    if cwd.is_some() && arguments.cwd_writable != Some(true) {
        return Err(ApiError::invalid_argument(
            "a run with a working directory needs cwd_writable true; upgrade the client",
        ));
    }

    let initial_bots = if is_group {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        {
            let route = resolve_group_route(&state, arguments.chat, account.id, &arguments)?;
            for bot in &route.bots {
                preflight_bot(
                    &state,
                    context.secrets,
                    state
                        .bots
                        .get(bot)
                        .cloned()
                        .ok_or_else(|| ApiError::not_found("no such Bot"))?,
                )?;
            }
            route.bots
        }
    } else {
        let (bot, ..) = preflight(
            context.state,
            arguments.chat,
            account.id,
            context.secrets,
            arguments.file,
        )?;
        vec![bot.id]
    };
    let mut question_candidates;
    let mut lock_bots;
    let mut _group;
    let mut admits;
    let mut gates;
    let mut retries = 0;
    loop {
        question_candidates = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            pending_question_candidates(&state, arguments.chat, account.id)
        };
        let answer_bots: HashSet<Id> = question_candidates
            .iter()
            .map(|(question, _)| question.bot)
            .collect();
        lock_bots = initial_bots.clone();
        lock_bots.extend(answer_bots.iter().copied());
        lock_bots.sort_unstable();
        lock_bots.dedup();
        #[cfg(feature = "test-support")]
        for bot in &answer_bots {
            super::question_pause::before_gate(*bot).await;
        }
        _group = if is_group {
            Some(context.groups.lock_many(&[arguments.chat]).await)
        } else {
            None
        };
        admits = Vec::new();
        for bot in &lock_bots {
            admits.push(context.runs.admit(*bot).await);
        }
        gates = Vec::new();
        for bot in &lock_bots {
            gates.push(context.runs.gate(*bot).await);
        }
        let current = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            pending_question_candidates(&state, arguments.chat, account.id)
        };
        let changed = question_candidates
            .iter()
            .map(|(question, _)| question.question)
            .ne(current.iter().map(|(question, _)| question.question));
        if !changed {
            break;
        }
        // A wait was answered and its Run immediately asked another Question
        // while this Message waited for the gates. Release the now-stale lock
        // set and retry against the current pending Questions.
        drop(gates);
        drop(admits);
        drop(_group);
        retries += 1;
        if retries >= 8 {
            return Err(ApiError::internal(
                "Questions kept changing while the Message waited",
            ));
        }
        tokio::task::yield_now().await;
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        drop(gates);
        drop(admits);
        drop(_group);
        let sender = record
            .result
            .as_ref()
            .and_then(|result| result.get("sender"))
            .and_then(Value::as_str)
            .and_then(|sender| sender.parse::<Id>().ok());
        if sender.is_some() {
            if sender != Some(account.id) {
                return Err(ApiError::idempotency_conflict(
                    "the command belongs to another Account",
                ));
            }
            return existing_outcome(context.store, command_id, record).await;
        }
        context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .reads_chat(arguments.chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
        return existing_outcome(context.store, command_id, record).await;
    }

    let route = if is_group {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        {
            let route = resolve_group_route(&state, arguments.chat, account.id, &arguments)?;
            if route.bots != initial_bots {
                return Err(ApiError::invalid_argument("the Group changed; try again"));
            }
            for bot in &route.bots {
                preflight_bot(
                    &state,
                    context.secrets,
                    state
                        .bots
                        .get(bot)
                        .cloned()
                        .ok_or_else(|| ApiError::not_found("no such Bot"))?,
                )?;
            }
            route
        }
    } else {
        preflight(
            context.state,
            arguments.chat,
            account.id,
            context.secrets,
            arguments.file,
        )?;
        GroupRoute {
            bots: initial_bots.clone(),
            mentions: Vec::new(),
            all_bots: false,
        }
    };

    // A candidate cloned before the gates may have been answered by another
    // device while this command waited. Only still-pending Questions are
    // answered here; a lost candidate falls back to its Bot's normal route.
    let question_candidates = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        question_candidates
            .into_iter()
            .filter(|(question, _)| {
                state.question(question.question).is_some_and(|current| {
                    current.pending()
                        && state.runs.get(&question.run).is_some_and(|run| {
                            run.status == RunStatus::Waiting
                                && run.question == Some(question.question)
                        })
                })
            })
            .collect::<Vec<_>>()
    };
    let answer_bots: HashSet<Id> = question_candidates
        .iter()
        .map(|(question, _)| question.bot)
        .collect();
    let routing_bots: Vec<Id> = route
        .bots
        .iter()
        .copied()
        .filter(|bot| !answer_bots.contains(bot))
        .collect();

    let mut drafts = Vec::new();
    let mut confirmations = Vec::new();
    let mut positions = BTreeMap::new();
    let mut question_answers = Vec::new();
    let mut queue_bots = Vec::new();
    for bot in &routing_bots {
        let active = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .chat_active_runs(arguments.chat)
                .into_iter()
                .find(|run| {
                    run.bot == *bot
                        && run.acting == account.id
                        && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
                })
                .cloned()
        };
        let redirect = active;
        queue_bots.push(*bot);
        if let Some(run) = &redirect {
            let (mut ended, confirmation) = stop_end_events(context, run)?;
            if run.settles_command {
                confirmations.push((run.command, confirmation));
            }
            drafts.append(&mut ended);
            #[cfg(feature = "test-support")]
            super::redirect_pause::before_append(run.bot).await;
        }
        let active = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            let mut active = state.active_runs(*bot).len();
            if redirect
                .as_ref()
                .is_some_and(|run| run.status == RunStatus::Running)
            {
                active = active.saturating_sub(1);
            }
            active
        };
        let position = u32::try_from(active)
            .ok()
            .and_then(|active| active.checked_add(1))
            .ok_or_else(|| ApiError::internal("too many runs are active"))?;
        positions.insert(*bot, position);
    }

    let mut question_expiries = Vec::new();
    for (question, run) in question_candidates {
        let due = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            crate::expiry::due_request(
                &state,
                &context.expiry,
                crate::expiry::ExpiryKind::Question,
                question.question,
            )
        };
        if let Some(due) = due {
            question_expiries.push(due);
            continue;
        }
        let answer_text = {
            let state = context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.message_text(&arguments.text, arguments.file)
        };
        question_answers.push((question, run, answer_text));
    }

    let message_at = drafts.len();
    let message = Id::new();
    let mut runs = Vec::new();
    let mut run_ids = Vec::new();
    for bot in &queue_bots {
        let run = Id::new();
        run_ids.push(run);
        runs.push(QueuedRun {
            bot: *bot,
            run,
            position: positions[bot],
            cwd: cwd.clone(),
        });
        let allow_silent = is_group
            && context
                .state
                .lock()
                .map_err(|_| ApiError::internal("state lock"))?
                .bots
                .get(bot)
                .is_some_and(|bot| bot.response_mode == neha::surface::BotResponseMode::All);
        drafts.push(
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(*bot),
                json!({
                    "run": run,
                    "chat": arguments.chat,
                    "bot": bot,
                    "message": message,
                    "command": command_id,
                    "settles_command": !is_group,
                    "allow_silent": allow_silent,
                }),
            )
            .acting(account.id),
        );
        if let Some(cwd) = &cwd {
            drafts.push(
                EventDraft::new(
                    EventKind::RunContext,
                    Author::Bot(*bot),
                    json!({
                        "run": run,
                        "working_dir": cwd,
                        "writable": arguments.cwd_writable == Some(true),
                    }),
                )
                .acting(account.id),
            );
        }
    }
    let mut added = json!({
        "message": message,
        "chat": arguments.chat,
        "text": arguments.text,
        "run": if is_group {
            json!(null)
        } else {
            json!(run_ids.first().copied().or_else(|| question_answers.first().map(|(_, run, _)| run.id)))
        },
        "runs": run_ids,
        "mentions": route.mentions,
        "all_bots": route.all_bots,
    });
    if let Some(file) = arguments.file {
        added["file"] = json!(file);
    }
    if let Some(reply) = arguments.reply_to {
        added["reply_to"] = json!(reply);
    }
    drafts.insert(
        message_at,
        EventDraft::new(EventKind::MessageAdded, Author::User(account.id), added),
    );
    drafts.extend(
        question_expiries
            .iter()
            .copied()
            .map(crate::expiry::expiry_draft),
    );
    for (question, run, text) in &question_answers {
        drafts.push(
            EventDraft::new(
                EventKind::QuestionDecided,
                Author::User(account.id),
                json!({
                    "question": question.question,
                    "run": run.id,
                    "user": account.id,
                    "message": message,
                    "decision": {"kind": "answered", "text": text},
                }),
            )
            .acting(account.id),
        );
    }
    let result = if is_group {
        serde_json::to_value(MessageSendResult {
            message,
            sender: account.id,
            status: if runs.is_empty() {
                MessageSendStatus::Sent
            } else {
                MessageSendStatus::Queued
            },
            runs,
            settled: true,
        })
        .map_err(json_error)?
    } else {
        if let Some(run) = runs.first() {
            let mut result = json!({
                "run": run.run,
                "status": RESULT_QUEUED,
                "position": run.position,
            });
            if let Some(cwd) = &run.cwd {
                result["cwd"] = json!(cwd);
            }
            result
        } else {
            if let Some((question, run, _)) = question_answers.first() {
                json!({
                    "message": message,
                    "run": run.id,
                    "question": question.question,
                    "status": "answered",
                })
            } else if let Some(due) = question_expiries.first() {
                json!({
                    "message": message,
                    "run": due.run(),
                    "question": due.id(),
                    "status": "expired",
                })
            } else {
                return Err(ApiError::internal("a Chat send has no run"));
            }
        }
    };
    let appended = append_confirming(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        confirmations,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: {
            let mut bots = queue_bots;
            bots.extend(question_answers.iter().map(|(_, run, _)| run.bot));
            bots.extend(question_expiries.iter().map(|due| due.bot()));
            bots.sort_unstable();
            bots.dedup();
            bots
        },
        events: appended.events,
    })
}

/// Stores a File's bytes and records the File in a Chat the account owns.
pub async fn file_upload(
    store: &Store,
    state: &Mutex<State>,
    blobs: &Blobs,
    account: &crate::identity::Account,
    chat: Id,
    upload: FileUpload,
) -> Result<Outcome, ApiError> {
    record_file(
        store,
        state,
        blobs,
        account.id,
        Author::User(account.id),
        chat,
        upload,
    )
    .await
}

/// Records a File for a Chat its owner or acting User may write.
pub(super) async fn record_file(
    store: &Store,
    state: &Mutex<State>,
    blobs: &Blobs,
    owner: Id,
    author: Author,
    chat: Id,
    upload: FileUpload,
) -> Result<Outcome, ApiError> {
    let FileUpload {
        name,
        media_type,
        bytes,
    } = upload;
    {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_conversation(chat, owner) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    // The name and type are refused before the bytes take any room.
    FileAdded::check_name(&name)
        .and_then(|()| FileAdded::check_media_type(&media_type))
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    // The bytes are written before the record that names them, so the record
    // never names bytes the Space does not hold.
    let sha256 = blobs.put(&bytes).await?;
    // A retried upload answers with the File it already recorded: the same
    // bytes, name, and type in the same Chat are the same File.
    let recorded = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        state
            .files_of(chat, None)
            .into_iter()
            .find(|view| {
                view.sha256 == sha256 && view.name == name && view.media_type == media_type
            })
            .cloned()
    };
    if let Some(recorded) = recorded {
        return Ok(Outcome {
            committed: None,
            result: serde_json::to_value(recorded).map_err(json_error)?,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let data = FileAdded {
        file: Id::new(),
        chat,
        name,
        media_type,
        size: bytes.len() as u64,
        sha256,
    };
    let draft = EventDraft::new(
        EventKind::FileAdded,
        author,
        serde_json::to_value(&data).map_err(json_error)?,
    );
    // A Bot's File acts for the User the run works for; a User's File has no
    // separate acting User.
    let draft = if matches!(author, Author::Bot(_)) {
        draft.acting(owner)
    } else {
        draft
    };
    let appended = append(
        store,
        state,
        Id::new(),
        format!("file.add:{}", data.sha256),
        vec![draft],
        None,
        None,
    )
    .await?;
    let Some(event) = appended.events.first() else {
        return Err(ApiError::internal("the File was not recorded"));
    };
    let summary = FileSummary {
        id: data.file,
        chat: data.chat,
        name: data.name,
        media_type: data.media_type,
        size: data.size,
        sha256: data.sha256,
        author: event.author,
        acting: event.acting,
        at: event.at,
        seq: event.seq,
    };

    Ok(Outcome {
        committed: Some(event.seq),
        result: serde_json::to_value(summary).map_err(json_error)?,
        queued: Vec::new(),
        events: appended.events,
    })
}
/// Lists the caller's Chats whose Bot they may use.
pub(super) fn chat_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let chats: Vec<&ChatView> = state
            .chats
            .values()
            .filter(|chat| chat.owner == account.id)
            .filter(|chat| state.can_use_bot(chat.bot, account.id).is_some())
            .collect();
        serde_json::to_value(chats).map_err(json_error)
    })
}

/// Lists the caller's Chats and Groups as Conversations.
pub(super) fn conversation_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let mut conversations = Vec::new();
        for chat in state.chats.values().filter(|chat| {
            chat.owner == account.id && state.can_use_bot(chat.bot, account.id).is_some()
        }) {
            conversations.push(ConversationView::Chat(chat.clone()));
        }
        for id in &state.group_order {
            if let Some(group) = state.reads_group(*id, account.id) {
                conversations.push(ConversationView::Group(group.clone()));
            }
        }
        serde_json::to_value(conversations).map_err(json_error)
    })
}

/// Lists the Groups the caller may read.
pub(super) fn group_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let groups = state
            .group_order
            .iter()
            .filter_map(|id| state.reads_group(*id, account.id))
            .collect::<Vec<_>>();
        serde_json::to_value(groups).map_err(json_error)
    })
}

/// Reads one Group the caller may see.
pub(super) fn group_show(
    context: &CommandContext<'_>,
    account: &Account,
    group: Id,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        state
            .reads_group(group, account.id)
            .ok_or_else(|| ApiError::not_found("no such Group"))
            .and_then(|group| serde_json::to_value(group).map_err(json_error))
    })
}

/// Lists the Files in a Conversation the caller may read.
pub(super) fn file_list(
    context: &CommandContext<'_>,
    account: &Account,
    chat: Id,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        if !state.reads_conversation(chat, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        serde_json::to_value(state.files_of(chat, None)).map_err(json_error)
    })
}

/// Reads a Chat's Messages after the caller's cursor.
pub(super) fn chat_read(
    context: &CommandContext<'_>,
    account: &Account,
    chat: Id,
    from: Option<Seq>,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        state
            .reads_chat(chat, account.id)
            .ok_or_else(|| ApiError::not_found("no such Chat"))?;
        serde_json::to_value(state.messages_of(chat, from)).map_err(json_error)
    })
}

/// Reads a Conversation's Messages after the caller's cursor.
pub(super) fn conversation_read(
    context: &CommandContext<'_>,
    account: &Account,
    conversation: Id,
    from: Option<Seq>,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        state
            .reads_conversation(conversation, account.id)
            .then(|| state.messages_of(conversation, from))
            .ok_or_else(|| ApiError::not_found("no such Conversation"))
            .and_then(|messages| serde_json::to_value(messages).map_err(json_error))
    })
}
