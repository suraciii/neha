//! Pure tool-offer rules shared by prompt assembly and context estimation.

use neha::id::Id;
use neha_loop::ToolSpec;
use neha_record::state::{State, StateAccess as _, has_readable_container};

/// Returns whether one Run may see the `present_task_status` tool.
///
/// Every Group or Board conversation offers it. In a 1:1 Chat only the User's
/// Primary Bot, or a dedicated Bot that can read at least one Group or Board
/// with that User, sees it; an ordinary private Bot with no task surface
/// keeps the tool out of its prompt and schemas.
#[must_use]
pub fn task_status_visible_for_run(state: &State, bot: Id, acting: Id, chat: Option<Id>) -> bool {
    if let Some(chat) = chat {
        if state.is_threaded_container(chat) {
            return true;
        }
    } else {
        return true;
    }
    if state.primary_bot(acting) == Some(bot) {
        return true;
    }
    has_readable_container(state, bot, acting)
}

/// Removes the rich in-app presentation tools a plain-text external channel
/// cannot render.
pub fn retain_channel_plain_text_tools(tools: &mut Vec<ToolSpec>) {
    tools.retain(|tool| {
        !matches!(
            tool.name.as_str(),
            neha_loop::tools::PRESENT_CARD
                | neha_loop::tools::PRESENT_TASK_STATUS
                | neha_loop::tools::PRESENT_WIDGET
        )
    });
}
