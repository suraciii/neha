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

use neha::record::{Author, EventKind, MAX_GROUP_CANVAS_BYTES, MemoryAnswered};
use neha::time::Timestamp;
use neha_computer::ToolOutput;
use neha_loop::LoopError;
use neha_loop::RecordedCall as LoopCall;
use neha_loop::tools::{CanvasEditCall, MemoryCall};
use serde::Serialize;
use serde_json::json;

use crate::bot::run::action::HistoryScope;
use crate::bot::run::journal::RunLog;
use crate::state::{CanvasView, ContainerKind, State, StateAccess};

// The existing single-document tools use the Board's default document.
const OVERVIEW: &str = "Overview";

/// Answers one Canvas tool call from the record.
pub(crate) async fn answer(
    log: &RunLog<'_>,
    admission: Option<&crate::commands::CommandContext<'_>>,
    step: u32,
    call: &LoopCall,
    request: &MemoryCall,
) -> Result<ToolOutput, LoopError> {
    match request {
        MemoryCall::CanvasRead => read(log, step, call).await,
        MemoryCall::CanvasEdit(request) => edit(log, admission, step, call, request).await,
        _ => Err(LoopError::Record(
            "the Canvas reader was given another memory call".to_owned(),
        )),
    }
}

/// Answers one `canvas_read` call.
///
/// The answer is recorded under the same lock a memory write takes, so a
/// replay reads the exact text the Model read the first time.
async fn read(log: &RunLog<'_>, step: u32, call: &LoopCall) -> Result<ToolOutput, LoopError> {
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
        read_answer(&state, &scope)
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
    admission: Option<&crate::commands::CommandContext<'_>>,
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
    // both first-layer checks: the acting Member and the write freeze.
    if let Some(context) = admission {
        crate::commands::admit_write_gate(context, log.acting, true, true)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
    }
    // The command surface takes the same Group lock, so a client's save and
    // this Run's save never plan from one revision and write two.
    let _group = log.locks().groups().lock_many(&[log.chat]).await;
    if let Some(answer) = recorded_answer(log, step, call)? {
        return Ok(ToolOutput::full(answer));
    }

    let at = log.expiry().clock().now();
    let (scope, kind, plan) = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let scope = HistoryScope::for_run(&state, log.run)?;
        let plan = plan_edit(&state, &scope, request, at);
        let kind = state.container_kind(scope.chat);
        (scope, kind, plan)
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
                        "group": scope.chat, "revision": revision, "content": content,
                    }),
                ),
                Some(ContainerKind::Board) => (
                    EventKind::BoardCanvasSaved,
                    json!({
                        "board": scope.chat, "doc": OVERVIEW, "revision": revision, "content": content,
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
        EditPlan::Answer(answer) => {
            let recorded = answered(log, step, call, &answer)?;
            log.append(vec![recorded]).await?;
            Ok(ToolOutput::full(answer))
        }
    }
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

/// Project only the selected Board document into the existing Canvas tool shape.
fn current_canvas(state: &State, chat: neha::id::Id) -> Option<CanvasView> {
    match state.container_kind(chat)? {
        ContainerKind::Chat => None,
        ContainerKind::Group => state.groups.get(&chat)?.canvas.clone(),
        ContainerKind::Board => {
            let canvas = state.board_canvas(chat)?;
            let doc = &canvas.docs[canvas.document_index(OVERVIEW)?];
            Some(CanvasView {
                revision: doc.revision,
                content: doc.content.clone(),
                updated_at: doc.updated_at,
                updated_by: doc.updated_by,
            })
        }
    }
}

/// States the Canvas a reader may see, or the refusal that closes the Group.
fn read_answer(state: &State, scope: &HistoryScope) -> String {
    if !scope.group {
        return chat_refusal();
    }
    if !still_reads(state, scope) {
        return group_refusal();
    }
    let current = current_canvas(state, scope.chat);
    let canvas = current.as_ref();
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
    scope: &HistoryScope,
    request: &CanvasEditCall,
    at: Timestamp,
) -> EditPlan {
    if !scope.group {
        return EditPlan::Answer(chat_refusal());
    }
    let allowed = match state.container_kind(scope.chat) {
        Some(ContainerKind::Board) => {
            state.can_save_board_canvas(scope.chat, Author::Bot(scope.bot), Some(scope.acting))
        }
        Some(ContainerKind::Group) => {
            state.can_act_in_conversation(scope.chat, scope.bot, scope.acting)
        }
        Some(ContainerKind::Chat) | None => return EditPlan::Answer(group_refusal()),
    };
    if !allowed {
        return EditPlan::Answer(forbidden_refusal());
    }
    let canvas = current_canvas(state, scope.chat);
    let current = canvas.as_ref();
    if current.is_none()
        && state
            .board_canvas(scope.chat)
            .is_some_and(|view| view.docs.len() >= neha::record::MAX_BOARD_CANVAS_DOCS)
    {
        return EditPlan::Answer(invalid_refusal("the Board has reached its document limit"));
    }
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
        revision: next,
        updated_at: at,
        updated_by: Author::Bot(scope.bot),
    })
    .to_string();

    EditPlan::Write {
        revision: next,
        content,
        answer,
    }
}

/// Whether the acting User and the Bot still read the Group.
fn still_reads(state: &State, scope: &HistoryScope) -> bool {
    state.reads_container(scope.chat, scope.acting)
        && state.bot_container_role(scope.chat, scope.bot).is_some()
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
    use crate::state::State;
    use crate::store::Projection as _;

    /// A State holding one Group whose owner may post and whose Bot may read.
    fn canvas_state(canvas: Option<&str>) -> (State, HistoryScope) {
        let owner = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let mut state = State::default();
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

    #[test]
    fn an_empty_canvas_reads_as_revision_zero() {
        let (state, scope) = canvas_state(None);
        let answer: serde_json::Value = serde_json::from_str(&read_answer(&state, &scope)).unwrap();

        assert_eq!(answer["revision"], 0);
        assert_eq!(answer["content"], "");
        assert_eq!(answer["updated_at"], serde_json::Value::Null);
        assert_eq!(answer["updated_by"], serde_json::Value::Null);
    }

    #[test]
    fn an_edit_writes_the_next_revision_and_only_a_matching_one() {
        let (state, scope) = canvas_state(None);
        let at = Timestamp::from_microseconds(42).unwrap();
        let plan = plan_edit(&state, &scope, &edit(0, None, "# Goals"), at);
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
        let plan = plan_edit(&state, &scope, &edit(0, None, "x"), at);
        let answer = answer_json(plan);
        assert_eq!(answer["error"], "conflict");
        assert_eq!(answer["revision"], 1);
        assert_eq!(answer["updated_by"]["kind"], "user");

        let plan = plan_edit(&state, &scope, &edit(1, Some("alpha"), "one"), at);
        assert_eq!(
            answer_json(plan)["error"],
            "no_unique_match",
            "two occurrences are not one exact match"
        );
        let plan = plan_edit(&state, &scope, &edit(1, Some("gamma"), "one"), at);
        assert_eq!(answer_json(plan)["matches"], 0);
        let plan = plan_edit(&state, &scope, &edit(1, Some("beta"), "B!"), at);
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
            &scope,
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
        let plan = plan_edit(&state, &scope, &edit(1, None, ""), at);
        let EditPlan::Write {
            revision, content, ..
        } = plan
        else {
            panic!("an empty whole write clears the Canvas");
        };
        assert_eq!((revision, content.as_str()), (2, ""));

        let plan = plan_edit(&state, &scope, &edit(1, None, "a\0b"), at);
        assert_eq!(answer_json(plan)["error"], "invalid");
        let large = "x".repeat(MAX_GROUP_CANVAS_BYTES + 1);
        let plan = plan_edit(&state, &scope, &edit(1, None, &large), at);
        assert_eq!(answer_json(plan)["error"], "invalid");
    }

    #[test]
    fn an_edit_outside_the_group_posts_nothing() {
        let (state, mut scope) = canvas_state(Some("notes"));
        scope.acting = Id::new();
        let plan = plan_edit(&state, &scope, &edit(1, None, "new"), Timestamp::UNIX_EPOCH);
        assert_eq!(answer_json(plan)["error"], "forbidden");
        assert_eq!(
            state.groups[&scope.chat].canvas.as_ref().unwrap().content,
            "notes"
        );
        // A Bot that lost its Group role writes nothing either.
        let (mut state, scope) = canvas_state(Some("notes"));
        let group = scope.chat;
        state
            .groups
            .get_mut(&group)
            .unwrap()
            .members
            .retain(|member| !matches!(member.member, GroupMemberRef::Bot { .. }));
        let plan = plan_edit(&state, &scope, &edit(1, None, "new"), Timestamp::UNIX_EPOCH);
        assert_eq!(answer_json(plan)["error"], "forbidden");
    }

    #[test]
    fn a_read_whose_group_closed_answers_the_refusal() {
        let (state, mut scope) = canvas_state(Some("notes"));
        scope.acting = Id::new();
        assert_eq!(read_answer(&state, &scope), group_refusal());
        scope.group = false;
        assert_eq!(read_answer(&state, &scope), chat_refusal());
    }
}
