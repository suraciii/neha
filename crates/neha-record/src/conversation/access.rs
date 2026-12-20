//! Who may read or write a Conversation.
//!
//! The projection answers the questions; this module names the answers. A
//! caller passes the same `State` lock it read the Conversation through, so a
//! rule cannot be checked against one projection and applied to another.

use neha::id::Id;

use crate::state::State;

use super::Error;

/// Checks that the User may use the Bot a Group member names.
///
/// A Personal Model may join a solo Group, which keeps the Owner's private
/// trust, but not a shared Group: sharing the container refuses the Model at
/// the Run boundary too, so adding one there would only strand the Bot.
pub fn require_group_bot_access(
    state: &State,
    bot: Id,
    user: Id,
    shared: bool,
) -> Result<(), Error> {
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
    if shared && state.bot_uses_personal_model(bot_view) {
        return Err(Error::invalid_argument(format!(
            "{} uses a Personal Model and cannot join a shared Group; switch it to a Space or Deployment Model first",
            bot_view.name
        )));
    }

    Ok(())
}

/// Checks that the User reads the Conversation.
pub fn require_readable_conversation(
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
pub fn require_group_file(file_in_scope: bool) -> Result<(), Error> {
    if file_in_scope {
        return Ok(());
    }

    Err(Error::invalid_argument(
        "a Group File must belong to the same Group",
    ))
}

/// Checks that a Reply names a Message in the same Conversation.
pub fn require_reply(reply_exists: bool) -> Result<(), Error> {
    if reply_exists {
        return Ok(());
    }

    Err(Error::invalid_argument(
        "a Reply must name a Message in the same Conversation",
    ))
}
