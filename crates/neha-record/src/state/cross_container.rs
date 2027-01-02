//! Cross-container read authorization for a Bot Run.
//!
//! A Run's origin container is its delivery anchor; only a 1:1 Chat admits a
//! cross-container read of another Group or Board the acting User and the Bot
//! may both read. These pure rules derive that authority from live Grants and
//! the Run's provenance, never from a second permission table.

use neha::id::Id;
use neha::record::{AutomationTrigger, GroupRole, RunOrigin};

use super::{RunView, State, StateAccess};

/// The guidance a 1:1 Chat read gets when it names no target container.
pub const CROSS_CONTAINER_GROUP_GUIDANCE: &str = "Pass `group` (call `list_my_groups` or `space_list_groups` first) when reading a Group or Board from a 1:1 Chat.";

/// The opaque refusal a cross-container read returns when the target is not
/// readable, so it never confirms whether the container exists.
pub const NO_SUCH_READABLE_CONTAINER: &str = "no such readable Group or Board";

/// The refusal a read of the current container returns when access closed.
pub const CONTAINER_CLOSED_REFUSAL: &str =
    "You no longer read this Group or Board, so its history is not available.";

/// The refusal a shared Group or Board returns for a cross-container read.
pub const SHARED_CROSS_CONTAINER_REFUSAL: &str = "This shared Group or Board cannot read another container's content to prevent cross-container disclosure; ask the User to return to a 1:1 Chat to inspect it.";

/// The refusal a solo Group or Board returns for a cross-container read.
pub const SOLO_CROSS_CONTAINER_REFUSAL: &str = "A solo Group or Board stays focused on its own container; ask the User to return to a 1:1 Chat to inspect other Groups or Boards.";

/// The guidance a 1:1 Chat write gets when it names no target container.
pub const CROSS_CONTAINER_WRITE_GROUP_GUIDANCE: &str = "Pass `group` (call `list_my_groups` or `space_list_groups` first) when updating a Group or Board from a 1:1 Chat.";

/// The refusal a write of the current container returns when it is closed.
pub const CONTAINER_WRITE_REFUSAL: &str =
    "You no longer post in this Group or Board, so its Tasks and Canvas cannot be updated.";

/// The refusal a cross-container write to an archived container returns.
pub const ARCHIVED_CONTAINER_WRITE_REFUSAL: &str = "This Group or Board is archived and read-only.";

/// The refusal a cross-container write returns when either party lacks `Post`.
pub const POST_ROLE_REQUIRED_REFUSAL: &str =
    "Writing to this Group or Board requires Post access for both the User and this Bot.";

/// The refusal a cross-container write returns when the target needs a fresh
/// one-time approval the call never received.
pub const CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED: &str = "This Group or Board needs the User's one-time confirmation for a cross-container write; call it again so the approval card can be shown.";

/// The container one structured tracking write targets and its trust shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WritableTarget {
    /// The Group or Board the write lands in.
    pub container: Id,
    /// Whether the write leaves the Run's 1:1 Chat for another container.
    pub cross_container: bool,
    /// Whether the target is a shared Group or Board.
    pub is_shared: bool,
}

/// Returns whether a Run may read another readable Group or Board from its 1:1
/// Chat.
///
/// The Run must belong to `(bot, acting, chat)`, have no Subagent identity,
/// and work in an unthreaded Chat the acting User still owns for this Bot. A
/// User-started, attended, non-quiet Run qualifies (including a shared Bot's
/// own 1:1 Chat); an Automation qualifies only when it is the acting User's
/// own clean Schedule, explicitly excluding Watchers, Webhooks, and
/// ProcessEvent wakes.
#[must_use]
pub fn cross_container_read_allowed(
    state: &State,
    bot: Id,
    acting: Id,
    chat: Id,
    run: &RunView,
) -> bool {
    if run.bot != bot || run.acting != acting || run.chat != chat || run.subagent.is_some() {
        return false;
    }
    if state.is_threaded_container(chat)
        || !state
            .reads_chat(chat, acting)
            .is_some_and(|view| view.bot == bot)
    {
        return false;
    }
    if run.origin == RunOrigin::User && run.origin_attended && !run.quiet {
        return true;
    }
    if run.origin != RunOrigin::Automation
        || run.quiet
        || super::taint::known_run_external_tainted(state, run) != Some(false)
    {
        return false;
    }
    let work_id = run.origin_automation.or_else(|| {
        (run.origin == RunOrigin::Automation)
            .then_some(run.automation)
            .flatten()
    });
    let Some(work) = work_id.and_then(|id| state.automation.get(&id)) else {
        return false;
    };
    matches!(work.trigger, AutomationTrigger::Schedule(_))
        && work.bot == run.bot
        && work.conversation == run.chat
        && work.creator == run.acting
        && work.prompt_author == Some(run.acting)
}

/// Resolves the container one read-only Group tool call may target.
///
/// Inside a Group or Board the current container is the only target: omitting
/// `group` reads it, while naming another one is refused with guidance to
/// return to a 1:1 Chat. From a 1:1 Chat, a Group or Board must be named
/// explicitly (except `library_search`'s own Conversation), and the target
/// must pass the live `acting ∩ bot ≥ Read` intersection while cross-container
/// reads remain allowed. Archived containers stay readable.
pub fn resolve_readable_target_container(
    state: &State,
    run: &RunView,
    requested_group: Option<Id>,
    allow_chat_self: bool,
) -> Result<Id, &'static str> {
    let threaded = state.is_threaded_container(run.chat);
    match requested_group {
        None => {
            if threaded {
                if reads_target(state, run.chat, run.bot, run.acting) {
                    Ok(run.chat)
                } else {
                    Err(CONTAINER_CLOSED_REFUSAL)
                }
            } else if allow_chat_self {
                if state
                    .reads_chat(run.chat, run.acting)
                    .is_some_and(|chat| chat.bot == run.bot)
                {
                    Ok(run.chat)
                } else {
                    Err(CONTAINER_CLOSED_REFUSAL)
                }
            } else {
                Err(CROSS_CONTAINER_GROUP_GUIDANCE)
            }
        }
        Some(target) => {
            if threaded {
                if target == run.chat {
                    if reads_target(state, target, run.bot, run.acting) {
                        Ok(target)
                    } else {
                        Err(CONTAINER_CLOSED_REFUSAL)
                    }
                } else if state.is_shared_container(run.chat) {
                    Err(SHARED_CROSS_CONTAINER_REFUSAL)
                } else {
                    Err(SOLO_CROSS_CONTAINER_REFUSAL)
                }
            } else if cross_container_read_allowed(state, run.bot, run.acting, run.chat, run)
                && state.is_threaded_container(target)
                && reads_target(state, target, run.bot, run.acting)
            {
                Ok(target)
            } else {
                Err(NO_SUCH_READABLE_CONTAINER)
            }
        }
    }
}

/// Returns whether a Run may write another readable Group or Board from its
/// 1:1 Chat.
///
/// Only the Bot's owner, speaking in person in an attended, non-quiet 1:1
/// Chat that still belongs to this Bot, qualifies; Automations, ProcessEvent
/// wakes, Subagents, shared-Bot use by another User, and quiet Runs never
/// cross containers for a write.
#[must_use]
pub fn cross_container_write_allowed(
    state: &State,
    bot: Id,
    acting: Id,
    chat: Id,
    run: &RunView,
) -> bool {
    if run.bot != bot || run.acting != acting || run.chat != chat || run.subagent.is_some() {
        return false;
    }
    if state.is_threaded_container(chat)
        || !state
            .reads_chat(chat, acting)
            .is_some_and(|view| view.bot == bot)
    {
        return false;
    }
    state
        .bots
        .get(&bot)
        .is_some_and(|view| view.owner == acting)
        && run.origin == RunOrigin::User
        && run.origin_attended
        && !run.quiet
}

/// Resolves the container one structured tracking write targets.
///
/// Inside a Group or Board the current container is the only writable target:
/// omitting `group` writes it, while naming another one is refused with the
/// shared or solo guidance. From a 1:1 Chat, a Group or Board must be named
/// explicitly and the write must satisfy the owner-only attended gate, the
/// live `acting ∩ bot` read intersection, an active target, and `Post` access
/// for both the User and the Bot. A shared target reports `is_shared` so the
/// approval gate can require a one-time confirmation.
pub fn resolve_writable_target_container(
    state: &State,
    run: &RunView,
    requested_group: Option<Id>,
) -> Result<WritableTarget, &'static str> {
    let threaded = state.is_threaded_container(run.chat);
    match requested_group {
        None => {
            if threaded {
                writable_current(state, run.chat, run.bot, run.acting)
            } else {
                Err(CROSS_CONTAINER_WRITE_GROUP_GUIDANCE)
            }
        }
        Some(target) => {
            if threaded {
                if target == run.chat {
                    writable_current(state, target, run.bot, run.acting)
                } else if state.is_shared_container(run.chat) {
                    Err(SHARED_CROSS_CONTAINER_REFUSAL)
                } else {
                    Err(SOLO_CROSS_CONTAINER_REFUSAL)
                }
            } else if !cross_container_write_allowed(state, run.bot, run.acting, run.chat, run)
                || !state.is_threaded_container(target)
                || !reads_target(state, target, run.bot, run.acting)
            {
                Err(NO_SUCH_READABLE_CONTAINER)
            } else if state.container_archived(target) {
                Err(ARCHIVED_CONTAINER_WRITE_REFUSAL)
            } else if !can_post_target(state, target, run.bot, run.acting) {
                Err(POST_ROLE_REQUIRED_REFUSAL)
            } else {
                Ok(WritableTarget {
                    container: target,
                    cross_container: true,
                    is_shared: state.is_shared_container(target),
                })
            }
        }
    }
}

/// Returns whether both the acting User and the Bot hold `Post` in `target`.
///
/// The Primary Bot's Space management covers its acting User's containers,
/// while every other Bot needs its own `Post` Grant.
#[must_use]
pub fn can_post_target(state: &State, target: Id, bot: Id, acting: Id) -> bool {
    state
        .container_role(target, acting)
        .is_some_and(|role| role.includes(GroupRole::Post))
        && (state.manages_space(bot, acting)
            || state
                .bot_container_role(target, bot)
                .is_some_and(|role| role.includes(GroupRole::Post)))
}

/// Resolves a write that stays inside the Run's current container.
fn writable_current(
    state: &State,
    target: Id,
    bot: Id,
    acting: Id,
) -> Result<WritableTarget, &'static str> {
    if state.container_archived(target) || !can_post_target(state, target, bot, acting) {
        return Err(CONTAINER_WRITE_REFUSAL);
    }
    Ok(WritableTarget {
        container: target,
        cross_container: false,
        is_shared: state.is_shared_container(target),
    })
}

/// Whether `acting` and `bot` may both read one threaded container.
fn reads_target(state: &State, target: Id, bot: Id, acting: Id) -> bool {
    state.reads_container(target, acting)
        && (state.manages_space(bot, acting) || state.bot_container_role(target, bot).is_some())
}

/// Returns whether the acting User and the Bot may both read at least one
/// Group or Board.
///
/// A 1:1 Chat offers cross-container read tools only while such a readable
/// container exists; the Primary Bot's Space management still requires the
/// acting User to read the container too.
#[must_use]
pub fn has_readable_container(state: &State, bot: Id, acting: Id) -> bool {
    state
        .groups
        .keys()
        .any(|&id| reads_target(state, id, bot, acting))
        || state
            .boards
            .keys()
            .any(|&id| reads_target(state, id, bot, acting))
}
