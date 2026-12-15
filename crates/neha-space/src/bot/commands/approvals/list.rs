//! Projects the approvals one Group member may see.

use super::*;

pub(crate) fn approval_cards_in(
    state: &State,
    group: Id,
    account: Id,
) -> Result<Vec<Value>, ApiError> {
    // Board and Group readers see the same bounded approval projection.
    if !crate::state::StateAccess::is_threaded_container(state, group)
        || !crate::state::StateAccess::reads_container(state, group, account)
    {
        return Err(ApiError::not_found("no such Group"));
    }
    state
        .approvals_visible_in(group, account)
        .into_iter()
        .map(|audience| {
            // A full card is answerable: a reader who lost access reads the
            // bounded projection instead, where `can_answer` says so.
            if audience.waiting_on == account && audience.can_answer {
                state
                    .approval(audience.approval)
                    .map(|view| {
                        let mut view = state.approval_for_viewer(view, account);
                        view.thread = audience.thread;
                        serde_json::to_value(&view).map_err(json_error)
                    })
                    .unwrap_or_else(|| serde_json::to_value(audience).map_err(json_error))
            } else {
                serde_json::to_value(audience).map_err(json_error)
            }
        })
        .collect()
}
