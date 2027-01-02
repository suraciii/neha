//! Pure tool-offer rules shared by real Run offers and context estimation.

use neha::id::Id;
use neha::record::RunOrigin;
use neha_loop::ToolSpec;
use neha_record::state::{RunView, State, StateAccess as _};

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
    let manages = state.manages_space(bot, acting);
    let readable = |id: Id| {
        state.reads_container(id, acting)
            && (manages || state.bot_container_role(id, bot).is_some())
    };
    state.groups.keys().any(|&id| readable(id)) || state.boards.keys().any(|&id| readable(id))
}

/// Applies the task-status and container tool policy shared by the live Run
/// offer and the context-breakdown estimate.
pub fn apply_container_tool_policy(
    state: &State,
    run: Option<&RunView>,
    bot: Id,
    acting: Id,
    chat: Option<Id>,
    tools: &mut Vec<ToolSpec>,
) {
    if !task_status_visible_for_run(state, bot, acting, chat) {
        tools.retain(|tool| tool.name != neha_loop::tools::PRESENT_TASK_STATUS);
    }
    let in_group = chat.is_some_and(|chat| state.is_threaded_container(chat));
    if in_group {
        return;
    }
    let cross_container_read = chat.is_some_and(|chat| {
        run.is_some_and(|run| {
            neha_record::state::cross_container_read_allowed(state, bot, acting, chat, run)
        })
    });
    if cross_container_read {
        tools.retain(|tool| {
            tool.name != neha_loop::tools::HANDOFF_TO_BOT
                && tool.name != neha_loop::tools::CANVAS_EDIT
                && !(neha_loop::tools::is_task(&tool.name)
                    && tool.name != neha_loop::tools::TASK_LIST)
        });
        if !state.manages_space(bot, acting)
            && !tools
                .iter()
                .any(|tool| tool.name == neha_loop::tools::LIST_MY_GROUPS)
        {
            tools.push(neha_loop::tools::list_my_groups_spec());
        }
    } else {
        tools.retain(|tool| {
            tool.name != neha_loop::tools::HANDOFF_TO_BOT
                && !neha_loop::tools::is_task(&tool.name)
                && !neha_loop::tools::GROUP_NAMES.contains(&tool.name.as_str())
                && !neha_loop::tools::CANVAS_NAMES.contains(&tool.name.as_str())
        });
    }
}

/// Applies the Subagent tool filter or adds the Subagent tools for an eligible
/// parent Run.
pub fn apply_subagent_tool_policy(
    tools: &mut Vec<ToolSpec>,
    subagent: Option<Id>,
    origin: RunOrigin,
) {
    if subagent.is_some() {
        tools.retain(|tool| neha_loop::tools::offered_to_subagent(&tool.name));
    } else if origin != RunOrigin::ProcessEvent {
        tools.extend(neha_loop::tools::subagent_specs());
    }
}

/// Adds the multi-Computer parameter and tools when this Run may act on a
/// granted Computer. Returns whether the grant applies.
pub fn apply_multi_computer_tool_policy(
    state: &State,
    run: &RunView,
    bot: Id,
    tools: &mut Vec<ToolSpec>,
) -> bool {
    let Some(bot_view) = state.bots.get(&bot) else {
        return false;
    };
    if crate::computer_access::eligible_granted_computers(state, run, bot_view).is_empty() {
        return false;
    }
    for tool in tools.iter_mut() {
        if neha_loop::tools::offers_computer_parameter(&tool.name) {
            neha_loop::tools::with_computer_parameter(tool);
        }
    }
    tools.extend(neha_loop::tools::multi_computer_specs());
    true
}

/// Applies every Run tool policy rule in the order the live offer uses them.
pub fn apply_run_tool_policy(
    state: &State,
    run: &RunView,
    bot: Id,
    acting: Id,
    chat: Option<Id>,
    tools: &mut Vec<ToolSpec>,
) {
    apply_container_tool_policy(state, Some(run), bot, acting, chat, tools);
    apply_subagent_tool_policy(tools, run.subagent, run.origin);
    apply_multi_computer_tool_policy(state, run, bot, tools);
}
