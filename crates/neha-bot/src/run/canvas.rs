//! The Bot's read and edit access to a Group's shared Markdown Canvas.
//!
//! `canvas_read` and `canvas_edit` are Record operations: they reach no
//! Computer, ask no approval, and read only the Run's own Group. An edit is
//! optimistic: the call names the revision it read, and a stale revision
//! answers a conflict instead of overwriting the other writer.
//!
//! The answers are completed here, but the events are recorded by the
//! Recorder: a resumed Run reads the answer it recorded instead of writing
//! again.

use neha::computer::ToolOutput;
use neha::record::{Author, EventKind, MAX_GROUP_CANVAS_BYTES, MemoryAnswered};
use neha::time::Timestamp;
use neha_loop::LoopError;
use neha_loop::RecordedCall as LoopCall;
use neha_loop::tools::{CanvasEditCall, MemoryCall};
use serde::Serialize;
use serde_json::json;

use crate::run::action::HistoryScope;
use crate::run::journal::RunLog;
use neha_record::state::{
    CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED, CanvasView, ContainerKind, State, StateAccess,
    WritableTarget, can_post_target, resolve_readable_target_container,
    resolve_writable_target_container,
};

/// Answers one Canvas tool call from the record.
pub async fn answer(
    log: &RunLog<'_>,
    step: u32,
    call: &LoopCall,
    request: &MemoryCall,
) -> Result<ToolOutput, LoopError> {
    match request {
        MemoryCall::CanvasRead { group } => read(log, step, call, *group).await,
        MemoryCall::CanvasEdit(request) => edit(log, step, call, request).await,
        _ => Err(LoopError::Record(
            "the Canvas reader was given another memory call".to_owned(),
        )),
    }
}

/// Answers one `canvas_read` call.
///
/// The answer is recorded under the same lock a memory write takes, so a
/// replay reads the exact text the Model read the first time.
async fn read(
    log: &RunLog<'_>,
    step: u32,
    call: &LoopCall,
    group: Option<neha::id::Id>,
) -> Result<ToolOutput, LoopError> {
    if let Some(answer) = recorded_answer(log, step, call)? {
        return Ok(ToolOutput::full(answer));
    }
    let _write = log.locks().approvals().await;
    if let Some(answer) = recorded_answer(log, step, call)? {
        return Ok(ToolOutput::full(answer));
    }
    let answer = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let scope = HistoryScope::for_run(&state, log.run)?;
        let run = state
            .runs
            .get(&log.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
        match resolve_readable_target_container(&state, run, group, false) {
            Ok(target) => read_answer(&state, &scope, target),
            Err(refusal) => refusal.to_owned(),
        }
    };
    log.append(vec![answered(log, step, call, &answer)?])
        .await?;

    Ok(ToolOutput::full(answer))
}

/// Answers one `canvas_edit` call.
///
/// The save and its answer commit together: a restart between them would lose
/// the revision the Model must read next, and a replay of the step finds the
/// answer and writes nothing.
async fn edit(
    log: &RunLog<'_>,
    step: u32,
    call: &LoopCall,
    request: &CanvasEditCall,
) -> Result<ToolOutput, LoopError> {
    if let Some(answer) = recorded_answer(log, step, call)? {
        return Ok(ToolOutput::full(answer));
    }
    let _write = log.locks().approvals().await;
    if let Some(answer) = recorded_answer(log, step, call)? {
        return Ok(ToolOutput::full(answer));
    }
    // This call records a save but never passes `action_started`, so it owns
    // the acting Member check.
    log.admit_write(true)
        .await
        .map_err(|error| LoopError::Record(error.to_string()))?;
    // Resolve the target before taking its lock: a 1:1 Chat names the Group or
    // Board, while an in-container call resolves its own container.
    let target = match resolve_edit_target(log, request.group) {
        Ok(target) => target,
        Err(refusal) => return record_canvas_answer(log, step, call, refusal.to_owned()).await,
    };
    // The command surface takes the same container lock, so a client's save
    // and this Run's save never plan from one revision and write two.
    let _group = log.locks().groups().lock_many(&[target.container]).await;
    if let Some(answer) = recorded_answer(log, step, call)? {
        return Ok(ToolOutput::full(answer));
    }

    let at = log.expiry().clock().now();
    // Recheck the target under its lock: a Grant revoked, an archive, or a
    // solo container turned shared while the call waited wins over the plan.
    let rechecked = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&log.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
        match resolve_writable_target_container(&state, run, request.group) {
            Ok(current) if current.container == target.container => Ok((
                current,
                neha_record::state::taint::run_external_tainted_hot(&state, log.run),
            )),
            Ok(_) => Err("the target Group or Board changed; call the tool again"),
            Err(refusal) => Err(refusal),
        }
    };
    let (target, external_taint) = match rechecked {
        Ok(rechecked) => rechecked,
        Err(refusal) => {
            return record_canvas_answer(log, step, call, refusal.to_owned()).await;
        }
    };
    if target.cross_container && (target.is_shared || external_taint) {
        let approvals = log
            .store()
            .reader()
            .approvals_for_run(log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let card = approvals.iter().find(|approval| {
            approval.run == log.run && approval.step == step && approval.call == call.call
        });
        let matches = card.is_some_and(|approval| {
            approval.decided == Some(true)
                && approval.tool == neha_loop::tools::CANVAS_EDIT
                && approval.arguments == call.arguments
        });
        if (target.is_shared && !matches) || (external_taint && card.is_some() && !matches) {
            return record_canvas_answer(
                log,
                step,
                call,
                CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED.to_owned(),
            )
            .await;
        }
    }
    let (kind, plan) = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let plan = plan_edit(&state, log.bot, log.acting, target, request, at);
        let kind = state.container_kind(target.container);
        (kind, plan)
    };
    match plan {
        EditPlan::Write {
            revision,
            content,
            answer,
        } => {
            // The two containers share optimistic editing but own distinct records.
            let (kind, data) = match kind {
                Some(ContainerKind::Group) => (
                    EventKind::GroupCanvasSaved,
                    json!({
                        "group": target.container, "revision": revision, "content": content,
                    }),
                ),
                Some(ContainerKind::Board) => (
                    EventKind::BoardCanvasSaved,
                    json!({
                        "board": target.container, "revision": revision, "content": content,
                    }),
                ),
                Some(ContainerKind::Chat) | None => {
                    return Err(LoopError::Record(
                        "a Canvas needs a threaded container".to_owned(),
                    ));
                }
            };
            let recorded = answered(log, step, call, &answer)?;
            log.append_at(vec![log.bot_draft(kind, data), recorded], at)
                .await?;
            Ok(ToolOutput::full(answer))
        }
        EditPlan::Answer(answer) => record_canvas_answer(log, step, call, answer).await,
    }
}

/// Resolves the container one Canvas edit targets from live state.
fn resolve_edit_target(
    log: &RunLog<'_>,
    group: Option<neha::id::Id>,
) -> Result<WritableTarget, &'static str> {
    let state = log
        .state()
        .read()
        .map_err(|_| "the Space state is locked")?;
    let run = state.runs.get(&log.run).ok_or("the run is gone")?;
    resolve_writable_target_container(&state, run, group)
}

/// Records and returns one Canvas answer without writing a save.
async fn record_canvas_answer(
    log: &RunLog<'_>,
    step: u32,
    call: &LoopCall,
    answer: String,
) -> Result<ToolOutput, LoopError> {
    let recorded = answered(log, step, call, &answer)?;
    log.append(vec![recorded]).await?;
    Ok(ToolOutput::full(answer))
}

/// The JSON a `canvas_read` answers with.
#[derive(Serialize)]
struct ReadAnswer<'a> {
    revision: u64,
    content: &'a str,
    updated_at: Option<Timestamp>,
    updated_by: Option<Author>,
}

/// The JSON a successful `canvas_edit` answers with.
#[derive(Serialize)]
struct EditAnswer {
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<neha::id::Id>,
    revision: u64,
    updated_at: Timestamp,
    updated_by: Author,
}

/// What one `canvas_edit` call should do.
enum EditPlan {
    /// Save this revision and content, then answer with the JSON.
    Write {
        /// The revision this save writes.
        revision: u64,
        /// The whole new Canvas.
        content: String,
        /// The tool result the Model reads.
        answer: String,
    },
    /// Answer with this JSON and write nothing.
    Answer(String),
}

/// Reads the Container's single shared Markdown Canvas.
fn current_canvas(state: &State, chat: neha::id::Id) -> Option<&CanvasView> {
    match state.container_kind(chat)? {
        ContainerKind::Chat => None,
        ContainerKind::Group => state.groups.get(&chat)?.canvas.as_ref(),
        ContainerKind::Board => state.boards.get(&chat)?.canvas.as_ref(),
    }
}

/// States the Canvas a reader may see, or the refusal that closes the Group.
fn read_answer(state: &State, scope: &HistoryScope, target: neha::id::Id) -> String {
    if !state.is_threaded_container(target) {
        return chat_refusal();
    }
    if !still_reads(state, scope, target) {
        return group_refusal();
    }
    let canvas = current_canvas(state, target);
    let answer = ReadAnswer {
        revision: canvas.map_or(0, |canvas| canvas.revision),
        content: canvas.map_or("", |canvas| canvas.content.as_str()),
        updated_at: canvas.map(|canvas| canvas.updated_at),
        updated_by: canvas.map(|canvas| canvas.updated_by),
    };

    serde_json::to_string(&answer).unwrap_or_else(|error| {
        json!({"error": format!("the Canvas answer could not be serialized: {error}")}).to_string()
    })
}

/// Plans one Canvas edit against the projection it just read.
fn plan_edit(
    state: &State,
    bot: neha::id::Id,
    acting: neha::id::Id,
    target: WritableTarget,
    request: &CanvasEditCall,
    at: Timestamp,
) -> EditPlan {
    let container = target.container;
    match state.container_kind(container) {
        Some(ContainerKind::Group | ContainerKind::Board) => {}
        Some(ContainerKind::Chat) => return EditPlan::Answer(chat_refusal()),
        None => return EditPlan::Answer(group_refusal()),
    }
    if !can_post_target(state, container, bot, acting) {
        return EditPlan::Answer(forbidden_refusal());
    }
    let current = current_canvas(state, container);
    let revision = current.map_or(0, |canvas| canvas.revision);
    if request.expected_revision != revision {
        return EditPlan::Answer(conflict_refusal(current));
    }
    let content = match &request.old_text {
        Some(old_text) => {
            // `find` and `rfind` name every start whose text matches, so two
            // overlapping starts (`aa` in `aaa`) are more than one occurrence.
            let unique = current.and_then(|canvas| {
                let first = canvas.content.find(old_text.as_str())?;
                (canvas.content.rfind(old_text.as_str()) == Some(first)).then_some(first)
            });
            let Some(first) = unique else {
                let matches = current
                    .and_then(|canvas| canvas.content.find(old_text.as_str()))
                    .map_or(0, |_| 2);
                return EditPlan::Answer(match_refusal(matches));
            };
            let canvas = current.expect("a matched Canvas exists");
            let mut content = canvas.content.clone();
            content.replace_range(first..first + old_text.len(), &request.new_text);
            content
        }
        None => request.new_text.clone(),
    };
    if content.len() > MAX_GROUP_CANVAS_BYTES {
        return EditPlan::Answer(invalid_refusal(&format!(
            "the Canvas would hold at most {MAX_GROUP_CANVAS_BYTES} bytes"
        )));
    }
    if content.contains('\0') {
        return EditPlan::Answer(invalid_refusal("a Canvas cannot contain NUL"));
    }
    let Some(next) = revision.checked_add(1) else {
        return EditPlan::Answer(invalid_refusal("the Canvas revision is exhausted"));
    };
    let answer = json!(EditAnswer {
        group: target.cross_container.then_some(container),
        revision: next,
        updated_at: at,
        updated_by: Author::Bot(bot),
    })
    .to_string();

    EditPlan::Write {
        revision: next,
        content,
        answer,
    }
}

/// Whether the acting User and the Bot still read the target container.
fn still_reads(state: &State, scope: &HistoryScope, target: neha::id::Id) -> bool {
    state.reads_container(target, scope.acting)
        && (state.manages_space(scope.bot, scope.acting)
            || state.bot_container_role(target, scope.bot).is_some())
}

/// The answer a Canvas call reads when the Run works in a Chat.
fn chat_refusal() -> String {
    "This tool reads a Group's Canvas; this Run works in a Chat.".to_owned()
}

/// The answer a Canvas call reads when the Group is no longer readable.
fn group_refusal() -> String {
    "You no longer read this Group, so its Canvas is not available.".to_owned()
}

/// The answer an edit reads when the caller may no longer write.
fn forbidden_refusal() -> String {
    json!({
        "error": "forbidden",
        "message": "You no longer post in this Group, so its Canvas cannot be edited.",
    })
    .to_string()
}

/// The answer an edit reads when its revision lost the race.
fn conflict_refusal(canvas: Option<&CanvasView>) -> String {
    json!({
        "error": "conflict",
        "revision": canvas.map_or(0, |canvas| canvas.revision),
        "updated_at": canvas.map(|canvas| canvas.updated_at),
        "updated_by": canvas.map(|canvas| canvas.updated_by),
        "hint": "read the Canvas again and retry with the revision you read",
    })
    .to_string()
}

/// The answer an edit reads when `old_text` names no single occurrence.
fn match_refusal(matches: usize) -> String {
    let said = if matches == 0 {
        "old_text does not appear in the Canvas".to_owned()
    } else {
        "old_text appears more than once".to_owned()
    };
    json!({
        "error": "no_unique_match",
        "matches": matches,
        "message": format!(
            "{said}; give text that appears exactly once, or omit old_text to write \
             the whole Canvas."
        ),
    })
    .to_string()
}

/// The answer an edit reads when the new Canvas breaks a bound.
fn invalid_refusal(message: &str) -> String {
    json!({"error": "invalid", "message": message}).to_string()
}

/// Returns the answer the record already holds for one Canvas call.
fn recorded_answer(
    log: &RunLog<'_>,
    step: u32,
    call: &LoopCall,
) -> Result<Option<String>, LoopError> {
    let state = log
        .state()
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

    Ok(state
        .memory_answer(log.run, step, &call.call)
        .map(str::to_owned))
}

/// The event that records one Canvas call's answer.
fn answered(
    log: &RunLog<'_>,
    step: u32,
    call: &LoopCall,
    answer: &str,
) -> Result<neha::record::EventDraft, LoopError> {
    let data = MemoryAnswered {
        run: log.run,
        step,
        call: call.call.clone(),
        answer: answer.to_owned(),
    };
    let data = serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;

    Ok(log.bot_draft(EventKind::MemoryAnswered, data))
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, EventKind, GroupCanvasSaved, GroupMemberRef, KIND_VERSION};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    use super::*;
    use neha_record::state::ReplayState;

    /// A State holding one Group whose owner may post and whose Bot may read.
    fn canvas_state(canvas: Option<&str>) -> (ReplayState, HistoryScope) {
        let owner = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let mut state = ReplayState::default();
        let mut apply = |kind, author, data, seq| {
            state
                .apply(&neha::record::Event {
                    seq: Seq::from_i64(seq).unwrap(),
                    kind,
                    version: KIND_VERSION,
                    at: Timestamp::UNIX_EPOCH,
                    author,
                    acting: None,
                    command: Some(Id::new()),
                    data,
                })
                .unwrap();
        };
        apply(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Owner", "is_admin": false}),
            1,
        );
        let computer = Id::new();
        apply(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            2,
        );
        apply(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": Id::new(),
            }),
            3,
        );
        apply(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Team"}),
            4,
        );
        apply(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
            5,
        );
        if let Some(content) = canvas {
            state
                .apply(&neha::record::Event {
                    seq: Seq::from_i64(6).unwrap(),
                    kind: EventKind::GroupCanvasSaved,
                    version: KIND_VERSION,
                    at: Timestamp::UNIX_EPOCH,
                    author: Author::User(owner),
                    acting: None,
                    command: Some(Id::new()),
                    data: serde_json::to_value(GroupCanvasSaved {
                        group,
                        revision: 1,
                        content: content.to_owned(),
                    })
                    .unwrap(),
                })
                .unwrap();
        }
        let scope = HistoryScope {
            run: Id::new(),
            chat: group,
            bot,
            acting: owner,
            group: true,
            cutoff: Seq::ZERO,
        };

        (state, scope)
    }

    fn edit(expected_revision: u64, old_text: Option<&str>, new_text: &str) -> CanvasEditCall {
        CanvasEditCall {
            group: None,
            expected_revision,
            old_text: old_text.map(str::to_owned),
            new_text: new_text.to_owned(),
        }
    }

    fn answer_json(plan: EditPlan) -> serde_json::Value {
        match plan {
            EditPlan::Answer(answer) => serde_json::from_str(&answer).unwrap(),
            EditPlan::Write { answer, .. } => serde_json::from_str(&answer).unwrap(),
        }
    }

    fn target(scope: &HistoryScope) -> WritableTarget {
        WritableTarget {
            container: scope.chat,
            cross_container: false,
            is_shared: false,
        }
    }

    #[test]
    fn an_empty_canvas_reads_as_revision_zero() {
        let (state, scope) = canvas_state(None);
        let answer: serde_json::Value =
            serde_json::from_str(&read_answer(&state, &scope, scope.chat)).unwrap();

        assert_eq!(answer["revision"], 0);
        assert_eq!(answer["content"], "");
        assert_eq!(answer["updated_at"], serde_json::Value::Null);
        assert_eq!(answer["updated_by"], serde_json::Value::Null);
    }

    #[test]
    fn an_edit_writes_the_next_revision_and_only_a_matching_one() {
        let (state, scope) = canvas_state(None);
        let at = Timestamp::from_microseconds(42).unwrap();
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(0, None, "# Goals"),
            at,
        );
        let EditPlan::Write {
            revision,
            content,
            answer,
        } = plan
        else {
            panic!("an empty Canvas accepts its first save");
        };
        assert_eq!(revision, 1);
        assert_eq!(content, "# Goals");
        let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["revision"], 1);
        assert_eq!(answer["updated_at"], json!(at));
        assert_eq!(answer["updated_by"]["kind"], "bot");

        let (state, scope) = canvas_state(Some("alpha beta alpha"));
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(0, None, "x"),
            at,
        );
        let answer = answer_json(plan);
        assert_eq!(answer["error"], "conflict");
        assert_eq!(answer["revision"], 1);
        assert_eq!(answer["updated_by"]["kind"], "user");

        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, Some("alpha"), "one"),
            at,
        );
        assert_eq!(
            answer_json(plan)["error"],
            "no_unique_match",
            "two occurrences are not one exact match"
        );
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, Some("gamma"), "one"),
            at,
        );
        assert_eq!(answer_json(plan)["matches"], 0);
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, Some("beta"), "B!"),
            at,
        );
        let EditPlan::Write {
            revision, content, ..
        } = plan
        else {
            panic!("one exact occurrence is replaced");
        };
        assert_eq!(revision, 2);
        assert_eq!(content, "alpha B! alpha");
    }

    #[test]
    fn an_overlapping_old_text_is_not_one_occurrence() {
        let (state, scope) = canvas_state(Some("aaa"));
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, Some("aa"), "b"),
            Timestamp::UNIX_EPOCH,
        );
        let answer = answer_json(plan);

        assert_eq!(
            answer["error"], "no_unique_match",
            "two overlapping starts are not one occurrence"
        );
        assert_eq!(answer["matches"], 2);
    }

    #[test]
    fn an_edit_can_clear_the_canvas_and_refuses_invalid_content() {
        let (state, scope) = canvas_state(Some("notes"));
        let at = Timestamp::UNIX_EPOCH;
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, None, ""),
            at,
        );
        let EditPlan::Write {
            revision, content, ..
        } = plan
        else {
            panic!("an empty whole write clears the Canvas");
        };
        assert_eq!((revision, content.as_str()), (2, ""));

        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, None, "a\0b"),
            at,
        );
        assert_eq!(answer_json(plan)["error"], "invalid");
        let large = "x".repeat(MAX_GROUP_CANVAS_BYTES + 1);
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, None, &large),
            at,
        );
        assert_eq!(answer_json(plan)["error"], "invalid");
    }

    #[test]
    fn an_edit_outside_the_group_posts_nothing() {
        let (state, mut scope) = canvas_state(Some("notes"));
        scope.acting = Id::new();
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, None, "new"),
            Timestamp::UNIX_EPOCH,
        );
        assert_eq!(answer_json(plan)["error"], "forbidden");
        assert_eq!(
            state.groups[&scope.chat].canvas.as_ref().unwrap().content,
            "notes"
        );
        // A Bot that lost its Group role writes nothing either.
        let (mut state, scope) = canvas_state(Some("notes"));
        let group = scope.chat;
        // Model a non-Primary specialist: the owner has a separate Primary Bot
        // whose Space management does not cover this specialist's write.
        let primary = Id::new();
        let owner = state.groups[&group].owner;
        state.bots.insert(
            primary,
            serde_json::from_value(json!({
                "id": primary,
                "owner": owner,
                "name": "Primary",
                "access": neha::record::BotAccess::OwnerOnly,
                "computer": Id::new(),
                "chat": Id::new(),
            }))
            .unwrap(),
        );
        state.primary_bots.insert(owner, primary);
        state
            .groups
            .get_mut(&group)
            .unwrap()
            .members
            .retain(|member| !matches!(member.member, GroupMemberRef::Bot { .. }));
        let plan = plan_edit(
            &state,
            scope.bot,
            scope.acting,
            target(&scope),
            &edit(1, None, "new"),
            Timestamp::UNIX_EPOCH,
        );
        assert_eq!(answer_json(plan)["error"], "forbidden");
    }

    #[test]
    fn a_read_whose_group_closed_answers_the_refusal() {
        let (state, mut scope) = canvas_state(Some("notes"));
        scope.acting = Id::new();
        assert_eq!(read_answer(&state, &scope, scope.chat), group_refusal());
        assert_eq!(read_answer(&state, &scope, Id::new()), chat_refusal());
    }
}
