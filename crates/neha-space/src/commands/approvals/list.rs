//! Projects the approvals one Group member may see.

use super::*;

pub(crate) fn approval_cards_in(
    state: &State,
    group: Id,
    account: Id,
    pending_approvals: &[neha_record::state::ApprovalView],
) -> Result<Vec<Value>, ApiError> {
    // Board and Group readers see the same bounded approval projection.
    if !neha_record::state::StateAccess::is_threaded_container(state, group)
        || !neha_record::state::StateAccess::reads_container(state, group, account)
    {
        return Err(ApiError::not_found("no such Group"));
    }
    pending_approvals
        .iter()
        .filter(|view| view.chat == group)
        .filter_map(|view| {
            state
                .approval_audience(view, account)
                .map(|audience| (view, audience))
        })
        .map(|(view, audience)| {
            // A full card is answerable: a reader who lost access reads the
            // bounded projection instead, where `can_answer` says so.
            if audience.waiting_on == account && audience.can_answer {
                let mut view = state.approval_for_viewer(view, account);
                view.thread = audience.thread;
                serde_json::to_value(&view).map_err(json_error)
            } else {
                serde_json::to_value(audience).map_err(json_error)
            }
        })
        .collect()
}

/// Answers `approval_list`: the caller's pending Approval cards, in the Chat
/// or threaded container asked for or across every one the caller reads.
pub(crate) async fn approval_list_command(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    chat: Option<Id>,
) -> Result<Outcome, ApiError> {
    let pending_approvals = context
        .core
        .store
        .reader()
        .pending_approvals(chat, false)
        .await
        .map_err(store_error)?;
    read(context.core.state, |state| {
        let mut shown = Vec::new();
        if chat.is_none_or(|id| state.chats.contains_key(&id)) {
            shown.extend(
                pending_approvals
                    .iter()
                    .filter(|view| {
                        view.acting == account.id
                            && view.decided.is_none()
                            && !view.expired
                            && chat.is_none_or(|id| view.chat == id)
                            && state.runs.get(&view.run).is_some_and(|run| {
                                run.status == neha_record::state::RunStatus::Waiting
                            })
                    })
                    .filter(|view| state.chats.contains_key(&view.chat))
                    // A card the account may no longer answer (lost Bot
                    // access) leaves the list instead of showing a
                    // read-only Card whose answer would be refused.
                    .filter(|view| state.approval_refusal(view, account.id).is_none())
                    .map(|view| {
                        serde_json::to_value(state.approval_for_viewer(view, account.id))
                            .map_err(json_error)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
        if let Some(group) = chat {
            if state.is_threaded_container(group) {
                shown.extend(approval_cards_in(
                    state,
                    group,
                    account.id,
                    &pending_approvals,
                )?);
            }
        } else {
            for id in &state.group_order {
                if state.reads_group(*id, account.id).is_some() {
                    shown.extend(approval_cards_in(
                        state,
                        *id,
                        account.id,
                        &pending_approvals,
                    )?);
                }
            }
            // Board Runs may need the same approval as a Group Run.
            for id in state.boards.keys() {
                if state.reads_board(*id, account.id).is_some() {
                    shown.extend(approval_cards_in(
                        state,
                        *id,
                        account.id,
                        &pending_approvals,
                    )?);
                }
            }
        }
        serde_json::to_value(shown).map_err(json_error)
    })
}
