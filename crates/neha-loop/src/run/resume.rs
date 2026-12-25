//! Rebuilds the step a Run continues from its recorded reply.

use neha::id::Id;
use neha::usage::Usage;

use crate::model::{Message, ToolSpec, WebActivityRecord};
use crate::tools;

use super::calls::{StepCall, model_calls, resumed_calls};
use super::{LoopError, Resume};

/// The common shape a resumed or freshly recorded step hands to dispatch.
pub(super) struct PreparedStep {
    pub(super) calls: Vec<StepCall>,
    pub(super) reply_usage: Usage,
    pub(super) from: usize,
    pub(super) approved: Option<Id>,
    pub(super) all_done: bool,
    pub(super) handoff: bool,
    pub(super) resumed_skips: Vec<neha::record::SkippedCall>,
    pub(super) replayed_observed: bool,
    pub(super) web_activities: Vec<WebActivityRecord>,
}

/// Rebuilds one resumed step without recording its reply or rerunning finished
/// calls.
pub(super) fn prepare_resume(
    resume: Resume,
    offered: &[ToolSpec],
    messages: &mut Vec<Message>,
) -> Result<PreparedStep, LoopError> {
    let Resume {
        content,
        calls,
        from,
        approved_action,
        usage,
        recovered,
        handoff,
        skipped,
        observation_recorded,
        continuation,
        web_activities,
        ..
    } = resume;
    let calls = resumed_calls(calls, offered)?;
    let from = from.min(calls.len());
    // The history ends with one result per call before `from`: a Computer
    // action's recorded result, or a memory call's recorded answer. Neither runs
    // again in a replay.
    if messages.len() < from + 1 {
        return Err(LoopError::Resume(
            "the history is shorter than the results it gave back".to_owned(),
        ));
    }
    let mut rebuilt = messages.split_off(messages.len() - from).into_iter();
    messages.push(
        Message::assistant_with_calls(content, model_calls(&calls)).with_continuation(continuation),
    );
    // A replayed successful screenshot of the built-in tool carries the picture
    // it recorded: it is the observation the reply was waiting on only when the
    // record says the picture was taken after the latest handoff resume. A
    // picture from before that resume shows the screen the User changed, so the
    // step may not refuse the Model's next decision as if it never looked.
    let mut replayed_observed = false;
    for call in calls.iter().take(from) {
        let result = rebuilt.next().ok_or_else(|| {
            LoopError::Resume("the record lost a replayed call's result".to_owned())
        })?;
        replayed_observed |= observation_recorded
            && call.recorded.server.is_none()
            && call.recorded.tool == tools::SCREENSHOT
            && !result.pictures.is_empty();
        messages.push(result);
    }
    let all_done = recovered && from >= calls.len();

    Ok(PreparedStep {
        calls,
        reply_usage: usage,
        from,
        approved: approved_action,
        all_done,
        handoff,
        resumed_skips: skipped,
        replayed_observed,
        web_activities,
    })
}
