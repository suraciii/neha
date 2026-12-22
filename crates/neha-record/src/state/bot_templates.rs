//! How Bot template link events enforce owner control.
//!
//! The link row itself lives in the projection, which sees every published
//! and revoked event of a batch; the State keeps nothing for it and checks
//! only that a Bot's owner authored the change.

use neha::record::{Author, BotTemplateLinkPublished, BotTemplateLinkRevoked, Event};

use super::*;

/// Validates that a Bot's owner publishes its template link.
pub(super) fn apply_published<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: BotTemplateLinkPublished,
) -> Result<(), String> {
    check_template_link_owner(state, event, data.bot)
}

/// Validates that a Bot's owner revokes its template link.
///
/// A revoke for a Bot without any stored link row is accepted and changes
/// nothing in the State: the projection ignores a revoke with no row.
pub(super) fn apply_revoked<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: BotTemplateLinkRevoked,
) -> Result<(), String> {
    check_template_link_owner(state, event, data.bot)
}

/// Checks that a template-link event is written by the Bot's owner.
fn check_template_link_owner<S: StateAccess>(
    state: &S,
    event: &Event,
    bot: Id,
) -> Result<(), String> {
    let Author::User(author) = event.author else {
        return Err("a Bot template link must be managed by a User".to_owned());
    };
    let view = state
        .bot(&bot)
        .ok_or("a Bot template link's Bot must exist")?;
    if view.owner != author {
        return Err("only a Bot's owner manages its template link".to_owned());
    }
    Ok(())
}
