//! Who may read or write a Conversation.
//!
//! The projection answers the questions; this module names the answers. A
//! caller passes the same `State` lock it read the Conversation through, so a
//! rule cannot be checked against one projection and applied to another.

use neha::id::Id;

use crate::state::State;

use super::Error;

/// Checks that the User may use the Bot a Group member names.
pub(crate) fn require_group_bot_access(state: &State, bot: Id, user: Id) -> Result<(), Error> {
    let bot_view = state
        .bots
        .get(&bot)
        .ok_or_else(|| Error::invalid_argument(format!("no such Bot: {bot}")))?;
    if !bot_view.access.allows(bot_view.owner, user) {
        let user_name = state
            .users
            .get(&user)
            .map_or_else(|| user.to_string(), |user| user.display_name.clone());
        return Err(Error::invalid_argument(format!(
            "{user_name} cannot use {} yet",
            bot_view.name
        )));
    }
    if let Some(model_id) = bot_view.model
        && let Some(model) = state.models.get(&model_id)
        && state
            .providers
            .get(&model.provider)
            .is_some_and(|provider| provider.owner.is_some())
    {
        return Err(Error::invalid_argument(format!(
            "{} uses a Personal Model and cannot join a Group; switch it to a Space or Deployment Model first",
            bot_view.name
        )));
    }

    Ok(())
}

/// Checks that the User reads the Conversation.
pub(crate) fn require_readable_conversation(
    state: &State,
    conversation: Id,
    account: Id,
) -> Result<(), Error> {
    if state.reads_conversation(conversation, account) {
        return Ok(());
    }

    Err(Error::not_found("no such Conversation"))
}

/// Checks that a File a Group Message carries belongs to the Group.
pub(crate) fn require_group_file(state: &State, group: Id, file: Id) -> Result<(), Error> {
    if state
        .files
        .get(group, file)
        .is_some_and(|view| view.chat == group)
    {
        return Ok(());
    }

    Err(Error::invalid_argument(
        "a Group File must belong to the same Group",
    ))
}

/// Checks that a Reply names a Message in the same Conversation.
pub(crate) fn require_reply(state: &State, conversation: Id, reply: Id) -> Result<(), Error> {
    if state
        .messages
        .iter()
        .any(|message| message.id == reply && message.chat == conversation)
    {
        return Ok(());
    }

    Err(Error::invalid_argument(
        "a Reply must name a Message in the same Conversation",
    ))
}
