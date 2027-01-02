use std::collections::VecDeque;
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use neha::computer::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, Picture, ToolOutput,
};
use neha::id::Id;
use neha::usage::Usage;
use serde_json::{Value, json};

use super::{
    Authorization, BudgetExceeded, BudgetKind, BudgetPressure, Compaction, CompactionMode,
    Delivery, Dispatched, FailureSignature, LoopError, QuestionAnswer, RecordedCall, Recorder,
    Resume, RunOutcome, RunRequest, Runtime, Steer, VaultAnswer, Waiting, WaitingApproval,
    WaitingCredential, WebSearchStepPlan, Yield, call_id, context_threshold, failure_target,
    retain_tokens, run,
};
use crate::model::{
    Continuation, Message, Model, ModelFailure, ModelReply, ModelRequest, NativeWebSearchSpec,
    ReasoningCapture, Role, ToolCall, ToolSpec, WebActivityRecord, WebSource,
};
use crate::tools::{self, MemoryCall, SpaceCall};
use neha::memory::{MemoryKind, MemoryScope};

#[tokio::test]
async fn an_exhausted_run_budget_stops_before_the_model() {
    let model = FakeModel::with(Vec::new());
    let mut recorder = TestRecorder {
        over_budget: true,
        ..TestRecorder::default()
    };
    let outcome = run(
        &FakeRuntime::default(),
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();
    match outcome {
        RunOutcome::Reply {
            text,
            succeeded,
            error_code,
            ..
        } => {
            assert!(!succeeded);
            assert!(text.contains("safe point"));
            assert_eq!(
                error_code,
                Some(neha::model::RunFailureCode::BudgetExceeded)
            );
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert!(model.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_pending_steers_pictures_reach_the_next_model_request() {
    let picture = Picture {
        media_type: "image/jpeg",
        bytes: vec![1, 2, 3].into(),
        width: 2,
        height: 2,
        display_width: 2,
        display_height: 2,
    };
    let steer = Steer {
        message: Id::new(),
        text: "look at this".to_owned(),
        pictures: vec![picture],
    };
    let model = FakeModel::with(vec![calls_reply(shell_calls(1)), reply("done")]);
    let mut recorder = TestRecorder {
        steers: VecDeque::from([Vec::new(), vec![steer.clone()]]),
        ..TestRecorder::default()
    };
    let request =
        RunRequest::new("system", vec![Message::user("start")], 100).with_reads_images(true);

    let outcome = run(&FakeRuntime::default(), &model, &mut recorder, request)
        .await
        .unwrap();

    assert!(matches!(
        outcome,
        RunOutcome::Reply {
            succeeded: true,
            ..
        }
    ));
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]
            .messages
            .iter()
            .all(|message| message.content.as_deref() != Some("look at this"))
    );
    let attached = requests[1]
        .messages
        .iter()
        .find(|message| message.content.as_deref() == Some("look at this"))
        .expect("the pending Steer joins the next request");
    assert_eq!(attached.pictures, steer.pictures);
    assert_eq!(
        recorder.consumed_steers,
        vec![Vec::new(), vec![steer.message]]
    );
}

fn shell_calls(count: usize) -> Vec<ToolCall> {
    (0..count)
        .map(|index| {
            call(
                &format!("call-{index}"),
                "shell",
                json!({"command": "true"}),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_single_reply_cannot_exceed_the_action_budget() {
    let model = FakeModel::with(vec![calls_reply(shell_calls(5))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        action_limit: Some(2),
        ..TestRecorder::default()
    };
    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    match outcome {
        RunOutcome::Reply {
            text, succeeded, ..
        } => {
            assert!(!succeeded);
            assert!(text.contains("Action limit"), "{text}");
            assert!(text.contains("actions used: 2"), "{text}");
            assert!(text.contains("limit: 2"), "{text}");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert_eq!(recorder.started.len(), 2);
    assert_eq!(runtime.actions.lock().unwrap().len(), 2);
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_drain_before_the_next_step_starts_no_model_request() {
    let model = FakeModel::with(vec![reply("unused")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        drains: VecDeque::from([true]),
        ..TestRecorder::default()
    };

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    assert!(
        matches!(outcome, RunOutcome::Draining),
        "a drain parks the Run instead of failing it: {outcome:?}"
    );
    assert!(
        model.requests.lock().unwrap().is_empty(),
        "no new Model attempt starts after the drain begins"
    );
    assert!(recorder.replies.is_empty());
    assert!(recorder.steps.is_empty());
}

#[tokio::test]
async fn a_drain_after_the_reply_starts_no_action() {
    let model = FakeModel::with(vec![calls_reply(shell_calls(2))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        // Step top, request loop, then the first tool call.
        drains: VecDeque::from([false, false, true]),
        ..TestRecorder::default()
    };

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    assert!(
        matches!(outcome, RunOutcome::Draining),
        "the recorded reply is kept and the Run parks: {outcome:?}"
    );
    assert_eq!(
        recorder.replies.len(),
        1,
        "the finished Model attempt's reply stays recorded"
    );
    assert!(recorder.started.is_empty());
    assert!(recorder.steps.is_empty(), "no step is completed");
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_drain_after_one_action_starts_no_next_action() {
    let model = FakeModel::with(vec![calls_reply(shell_calls(2))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        // Step top, request loop, the first tool call, its post-approval
        // recheck, then the second tool call.
        drains: VecDeque::from([false, false, false, false, true]),
        ..TestRecorder::default()
    };

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    assert!(
        matches!(outcome, RunOutcome::Draining),
        "the finished Action is kept and the Run parks: {outcome:?}"
    );
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(recorder.finished.len(), 1);
    assert_eq!(runtime.actions.lock().unwrap().len(), 1);
    assert!(recorder.steps.is_empty(), "no step is completed");
}

#[tokio::test]
async fn a_drain_during_approval_starts_no_action() {
    let model = FakeModel::with(vec![call_reply("shell", json!({"command": "true"}))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        approve_drains: true,
        ..TestRecorder::default()
    };

    let error = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .expect_err("a drain during approval stops the run");

    assert!(matches!(error, LoopError::Draining), "{error:?}");
    assert_eq!(
        recorder.replies.len(),
        1,
        "the finished Model attempt's reply stays recorded"
    );
    assert_eq!(recorder.approvals.len(), 1);
    assert!(recorder.started.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_drain_before_action_started_stops_the_run_without_recording_it() {
    let model = FakeModel::with(vec![call_reply("shell", json!({"command": "true"}))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        action_start_drains: true,
        ..TestRecorder::default()
    };

    let error = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .expect_err("a drain at action start stops the run cleanly");

    assert!(matches!(error, LoopError::Draining), "{error:?}");
    assert_eq!(recorder.replies.len(), 1, "the reply stays recorded");
    assert!(
        recorder.started.is_empty(),
        "an Action that will not run is not recorded as started"
    );
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_deadline_that_passes_during_the_model_request_stops_the_first_action() {
    let model = FakeModel::with(vec![calls_reply(shell_calls(3))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        wall_clock_after_reply: true,
        ..TestRecorder::default()
    };
    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    match outcome {
        RunOutcome::Reply {
            text, succeeded, ..
        } => {
            assert!(!succeeded);
            assert!(text.contains("wall-clock limit"), "{text}");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert!(recorder.started.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_deadline_that_passes_mid_step_stops_the_remaining_actions() {
    let model = FakeModel::with(vec![calls_reply(shell_calls(3))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        wall_clock_after_actions: Some(1),
        ..TestRecorder::default()
    };
    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    match outcome {
        RunOutcome::Reply {
            text, succeeded, ..
        } => {
            assert!(!succeeded);
            assert!(text.contains("wall-clock limit"), "{text}");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(runtime.actions.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_refused_action_ends_the_run_without_dispatching_it() {
    let model = FakeModel::with(vec![calls_reply(shell_calls(2))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        refuse_action: Some("this Hosted Computer stopped admitting work".to_owned()),
        ..TestRecorder::default()
    };
    let error = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap_err();

    assert!(
        matches!(
            &error,
            LoopError::Refused(reason) if reason == "this Hosted Computer stopped admitting work"
        ),
        "the refusal carries its own reason: {error}"
    );
    assert!(
        runtime.actions.lock().unwrap().is_empty(),
        "a refused action never reaches the Computer"
    );
    assert!(
        recorder.started.is_empty(),
        "a refused action is not recorded as started"
    );
}

#[tokio::test]
async fn a_deadline_that_passes_during_approval_stops_before_action_started() {
    let model = FakeModel::with(vec![call_reply("shell", json!({"command": "true"}))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        wall_clock_after_approval: true,
        ..TestRecorder::default()
    };
    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    match outcome {
        RunOutcome::Reply {
            text, succeeded, ..
        } => {
            assert!(!succeeded);
            assert!(text.contains("wall-clock limit"), "{text}");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert_eq!(recorder.approvals.len(), 1);
    assert!(recorder.started.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_deadline_that_passes_during_compaction_stops_before_the_request() {
    let model = FakeModel::with(vec![reply("unused")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        wall_clock_after_compact: true,
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("go")], 10).with_context_window(100);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("wall-clock limit"), "{text}");
    assert_eq!(recorder.compacted.len(), 1);
    assert!(model.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_deadline_that_passes_during_retry_compaction_stops_the_retry() {
    let model = FakeModel::with(vec![too_large(), reply("unused")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("s")]))]),
        wall_clock_after_compact: true,
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("x".repeat(400))], 100)
        .with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("wall-clock limit"), "{text}");
    assert_eq!(recorder.compacted.len(), 1);
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[derive(Default)]
struct FakeModel {
    replies: Mutex<VecDeque<Result<ModelReply, ModelFailure>>>,
    requests: Mutex<Vec<ModelRequest>>,
    stream_resets: Mutex<usize>,
}

impl FakeModel {
    fn with(replies: Vec<Result<ModelReply, ModelFailure>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
            stream_resets: Mutex::new(0),
        }
    }
}

impl Model for FakeModel {
    fn complete(
        &self,
        request: ModelRequest,
    ) -> impl Future<Output = Result<ModelReply, ModelFailure>> + Send {
        self.requests.lock().unwrap().push(request);
        let reply = self.replies.lock().unwrap().pop_front().unwrap();
        async move { reply }
    }

    fn reset_text_stream(&self) {
        *self.stream_resets.lock().unwrap() += 1;
    }
}

/// A Computer whose workspace is a list of files.
#[derive(Default)]
struct FakeRuntime {
    actions: Mutex<Vec<Action>>,
    files: Mutex<Vec<(String, Vec<u8>)>>,
    served: Mutex<Vec<SpaceCall>>,
    /// The reasons each `yield_point` answers with, in order; `None` once
    /// they run out.
    yields: Mutex<VecDeque<Option<Yield>>>,
    /// Whether each `yield_point` call was for an action that changes the
    /// screen's keyboard or mouse.
    input_checks: Mutex<Vec<bool>>,
    /// The reason a served call stands the run aside with, once.
    aside_after_serve: Mutex<Option<Yield>>,
    /// The picture every action hands back after it runs.
    picture: Option<Picture>,
    /// The pictures an action hands back after it runs, when it makes several.
    pictures: Vec<Picture>,
    /// How many screenshots fail before the rest succeed.
    fail_screenshots: Mutex<usize>,
    /// The results scripted for shell actions, in order; once they run out, a
    /// shell action succeeds with `42`.
    shell_results: Mutex<VecDeque<ActionResult>>,
    /// The results scripted for Space-served calls, in order; once they run
    /// out, a served call succeeds with its default body.
    served_results: Mutex<VecDeque<ActionResult>>,
    /// The results scripted for managed process calls, in order.
    process_results: Mutex<VecDeque<ActionResult>>,
    fail_writes: bool,
    lost: bool,
    slow_writes: bool,
}

impl FakeRuntime {
    /// A Computer that goes away before it answers.
    fn lost() -> Self {
        Self {
            lost: true,
            ..Self::default()
        }
    }
}

impl ComputerRuntime for FakeRuntime {
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl Future<Output = ActionResult> + Send {
        self.actions.lock().unwrap().push(action.clone());
        let lost = self.lost;
        let scripted = matches!(action, Action::Shell { .. })
            .then(|| self.shell_results.lock().unwrap().pop_front())
            .flatten();
        let fail_screenshot = matches!(
            action,
            Action::Screen {
                command: neha::computer::ScreenCommand::Screenshot,
            }
        ) && {
            let mut left = self.fail_screenshots.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                true
            } else {
                false
            }
        };
        async move {
            if lost {
                return ActionResult {
                    status: ActionStatus::Unknown,
                    output: ToolOutput::full("the Computer went offline"),
                    error: Some("the Computer went offline".to_owned()),
                    usage: Box::new(Usage::default()),
                };
            }
            if let Some(result) = scripted {
                return result;
            }
            if fail_screenshot {
                return ActionResult::failed("the screen could not be captured");
            }
            ActionResult::succeeded(ToolOutput::full("42"))
        }
    }

    fn take_picture(&self) -> Option<Picture> {
        self.picture.clone()
    }

    fn take_pictures(&self) -> Vec<Picture> {
        if self.pictures.is_empty() {
            self.picture.clone().into_iter().collect()
        } else {
            self.pictures.clone()
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(&self, path: &str) -> impl Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let found = self
            .files
            .lock()
            .unwrap()
            .iter()
            .find(|(stored, _)| stored == path)
            .map(|(_, bytes)| bytes.clone());
        let lost = self.lost;
        async move {
            if lost {
                return Err(ByteError::Lost("the Computer went offline".to_owned()));
            }
            found.ok_or_else(|| ByteError::Failed(format!("cannot read {path}")))
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl Future<Output = Result<(), ByteError>> + Send {
        let written = if self.lost {
            Err(ByteError::Lost("the Computer went offline".to_owned()))
        } else if self.slow_writes {
            Err(ByteError::TimedOut(
                "the Computer did not answer in time".to_owned(),
            ))
        } else if self.fail_writes {
            Err(ByteError::Failed("the workspace is full".to_owned()))
        } else {
            self.files.lock().unwrap().push((path.to_owned(), bytes));
            Ok(())
        };
        async move { written }
    }
}

impl Runtime for FakeRuntime {
    #[allow(clippy::manual_async_fn)]
    fn process_on(
        &self,
        _computer: Option<Id>,
        _call: neha::computer::ProcessCall,
    ) -> impl Future<Output = ActionResult> + Send {
        let scripted = self.process_results.lock().unwrap().pop_front();
        async move {
            scripted.unwrap_or_else(|| {
                ActionResult::succeeded(ToolOutput::full(r#"{"session":"sess-1"}"#))
            })
        }
    }
    #[allow(clippy::manual_async_fn)]
    fn serve(
        &self,
        _action: Id,
        call: SpaceCall,
    ) -> impl Future<Output = Result<ActionResult, LoopError>> + Send {
        // A screen_act batch runs its commands the way the Space's runtime
        // does, so a test reads the same action list a plain screen tool
        // produced before the tool was consolidated.
        if let SpaceCall::ScreenAct(batch) = &call {
            let mut actions = self.actions.lock().unwrap();
            for step in &batch.commands {
                if let crate::ScreenStep::Command(command) = step {
                    actions.push(Action::Screen {
                        command: command.clone(),
                    });
                }
            }
            if batch.observe {
                actions.push(Action::Screen {
                    command: neha::computer::ScreenCommand::Screenshot,
                });
            }
        }
        self.served.lock().unwrap().push(call);
        let scripted = self.served_results.lock().unwrap().pop_front();
        async move {
            Ok(scripted
                .unwrap_or_else(|| ActionResult::succeeded(ToolOutput::full("the skill body"))))
        }
    }

    fn begin_decision(&self) {}

    #[allow(clippy::manual_async_fn)]
    fn yield_point(
        &self,
        screen_input: Option<bool>,
    ) -> impl Future<Output = Option<Yield>> + Send {
        self.input_checks
            .lock()
            .unwrap()
            .push(screen_input == Some(true));
        let reason = self.yields.lock().unwrap().pop_front().flatten();
        async move { reason }
    }

    fn standing_aside(&self) -> Option<Yield> {
        self.aside_after_serve.lock().unwrap().take()
    }
}

/// The record, in the order the loop wrote it.
#[derive(Default)]
struct TestRecorder {
    steps: Vec<(u32, Usage, u32)>,
    /// The web activities each recorded step carried, in order.
    step_web_activities: Vec<(u32, Vec<WebActivityRecord>)>,
    skipped: Vec<(u32, Vec<neha::record::SkippedCall>)>,
    replies: Vec<(u32, Option<String>, Vec<RecordedCall>, Usage)>,
    /// The web activities each recorded reply carried, in order.
    reply_web_activities: Vec<(u32, Vec<WebActivityRecord>)>,
    /// The Steers each request consumed, in request order.
    consumed_steers: Vec<Vec<Id>>,
    /// The pending Steers each request reads, in request order.
    steers: VecDeque<Vec<Steer>>,
    /// The `already_seen` slices passed to `wait_for_steer_preemption`.
    preempt_seen: Mutex<Vec<Vec<Id>>>,
    /// Whether each `wait_for_steer_preemption` call resolves (after one yield)
    /// or stays pending forever.
    preempt_triggers: Mutex<VecDeque<bool>>,
    reasoning: Vec<(u32, Option<ReasoningCapture>)>,
    approvals: Vec<(u32, String, Id)>,
    /// The answers `approve` returns in order; Allow once it runs out.
    decisions: VecDeque<Authorization>,
    started: Vec<(u32, String, Id)>,
    /// The calls each action start checkpointed, in order.
    start_skips: Vec<(u32, Vec<neha::record::SkippedCall>)>,
    finished: Vec<(u32, ActionStatus)>,
    /// The picture each finished action handed the record, in order.
    pictures: Vec<Option<Picture>>,
    memories: Vec<(u32, tools::MemoryCall)>,
    plans: Vec<(u32, tools::PlanCall)>,
    subagents: Vec<(u32, tools::SubagentCall)>,
    /// The Vault calls the loop asked about, in order.
    vaults: Vec<(u32, String, String)>,
    /// The answers `vault` returns in order; an answer once it runs out.
    vault_answers: VecDeque<VaultAnswer>,
    /// The answers `question` returns in order; an answer once it runs out.
    question_answers: VecDeque<QuestionAnswer>,
    refusals: Vec<(u32, String, String)>,
    /// The compactions `compact` returns, in order; `None` once it runs out.
    compactions: VecDeque<Option<Compaction>>,
    /// The steps and Messages `compact` was asked about.
    compacted: Vec<(u32, Vec<Message>)>,
    /// The tool table `compact` was asked about.
    compacted_tools: Vec<Vec<ToolSpec>>,
    /// The retained-tail token budget `compact` was asked about.
    compacted_retention: Vec<u32>,
    /// The compaction slot each `compact` call asked for.
    compacted_modes: Vec<CompactionMode>,
    /// The instructions `instruction` returns, in order; `None` once it
    /// runs out.
    instructions: VecDeque<Option<String>>,
    /// The static-prefix boundaries paired with the rebuilt instructions, in
    /// order; `None` once it runs out.
    instruction_statics: VecDeque<Option<usize>>,
    /// The sentences `one_shot_note` returns, in order; `None` once it runs
    /// out.
    one_shot_notes: VecDeque<Option<String>>,
    /// The reminders `step_reminder` returns, in order; `None` once it runs
    /// out.
    step_reminders: VecDeque<Option<String>>,
    /// Optional reminder queued by `compact` when a compaction succeeds,
    /// mirroring `RunRecorder::compact` calling `task_reminder.note_compacted()`.
    step_reminder_on_compaction: Option<String>,
    /// The answers `cancelled` returns, in order; `false` once it runs out.
    stops: VecDeque<bool>,
    /// The answers `draining` returns, in order; `false` once it runs out.
    drains: VecDeque<bool>,
    /// The web tool plans the loop asks for, in step order; `None` once it
    /// runs out.
    web_search_plans: VecDeque<Option<WebSearchStepPlan>>,
    /// How many times the loop asked for a web tool plan.
    web_search_plan_calls: usize,
    /// Whether the Run budget is already exhausted.
    over_budget: bool,
    /// If set, `budget_exceeded` returns a wall-clock refusal on that 1-based call.
    budget_exceeded_on_call: Option<usize>,
    /// How many times `budget_exceeded` has been asked.
    budget_exceeded_calls: usize,
    /// Per-step budget pressure signals returned by `budget_pressure`, in
    /// order; defaults to `Normal` once exhausted.
    budget_pressures: VecDeque<BudgetPressure>,
    /// The Action limit the fake recorder enforces after each dispatch.
    action_limit: Option<u32>,
    /// Whether the wall-clock budget passes as soon as a reply is recorded.
    wall_clock_after_reply: bool,
    /// How many Actions must start before the wall-clock budget passes.
    wall_clock_after_actions: Option<usize>,
    /// Whether the wall-clock budget passes while compaction waits.
    wall_clock_after_compact: bool,
    /// Whether the wall-clock budget passes while approval waits.
    wall_clock_after_approval: bool,
    /// The reason the next action start is refused with, once.
    refuse_action: Option<String>,
    /// Whether `approve` reports that the Pod began draining.
    approve_drains: bool,
    /// Whether `action_started` reports that the Pod began draining.
    action_start_drains: bool,
    /// The method that fails, named by its entry in `order`.
    fail_at: Option<&'static str>,
    order: Vec<&'static str>,
    /// The nudge `silent_reply_nudge` returns, once; `None` afterwards.
    silent_nudge: Option<String>,
    /// How many times the loop asked for a silent-reply nudge.
    silent_nudge_calls: usize,
    /// The deliveries the nudge was asked about, in call order.
    nudged_deliveries: Vec<Vec<Id>>,
    /// The finished Subagent work each request reads, in request order.
    deliveries: VecDeque<Vec<Delivery>>,
    /// When true, `may_end_silently` returns `false` even on an `allow_silent`
    /// Run (modeling a Run that was addressed by a steer or took a visible
    /// side effect).
    disallow_silent: bool,
    /// When true, `has_unread_steers` returns `true` so a pre-steer `NO_REPLY`
    /// skips the non-silent nudge and lets the next step read the steer.
    unread_steers: bool,
}

impl TestRecorder {
    /// A record that refuses the first action it is asked about.
    fn that_waits() -> Self {
        Self {
            decisions: VecDeque::from([Authorization::Wait(Dispatched::default())]),
            ..Self::default()
        }
    }

    fn record(&mut self, entry: &'static str) -> Result<(), LoopError> {
        self.order.push(entry);
        if self.fail_at == Some(entry) {
            return Err(LoopError::Record("no".to_owned()));
        }
        Ok(())
    }
}

impl Recorder for TestRecorder {
    async fn steers(&mut self) -> Result<Vec<Steer>, LoopError> {
        Ok(self.steers.pop_front().unwrap_or_default())
    }

    async fn wait_for_steer_preemption(&self, already_seen: &[Id]) {
        self.preempt_seen
            .lock()
            .unwrap()
            .push(already_seen.to_vec());
        let trigger = self
            .preempt_triggers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(false);
        if trigger {
            tokio::task::yield_now().await;
        } else {
            std::future::pending::<()>().await;
        }
    }

    async fn cancelled(&mut self) -> bool {
        self.stops.pop_front().unwrap_or(false)
    }

    async fn draining(&mut self) -> bool {
        self.drains.pop_front().unwrap_or(false)
    }

    async fn budget_exceeded(&mut self) -> Option<BudgetExceeded> {
        self.budget_exceeded_calls += 1;
        if self.budget_exceeded_on_call == Some(self.budget_exceeded_calls) {
            return Some(BudgetExceeded::WallClock {
                elapsed: Duration::from_secs(61),
                limit: Duration::from_secs(60),
            });
        }
        if self.over_budget {
            return Some(BudgetExceeded::Actions { used: 1, limit: 1 });
        }
        if let Some(limit) = self.action_limit
            && self.started.len() >= limit as usize
        {
            return Some(BudgetExceeded::Actions {
                used: self.started.len(),
                limit,
            });
        }
        if self.wall_clock_after_reply && !self.replies.is_empty()
            || self
                .wall_clock_after_actions
                .is_some_and(|after| self.started.len() >= after)
            || self.wall_clock_after_compact && !self.compacted.is_empty()
            || self.wall_clock_after_approval && !self.approvals.is_empty()
        {
            return Some(BudgetExceeded::WallClock {
                elapsed: Duration::from_secs(61),
                limit: Duration::from_secs(60),
            });
        }
        None
    }

    async fn budget_pressure(&mut self) -> BudgetPressure {
        self.budget_pressures
            .pop_front()
            .unwrap_or(BudgetPressure::Normal)
    }

    async fn instruction(&mut self) -> Result<Option<String>, LoopError> {
        Ok(self.instructions.pop_front().flatten())
    }

    async fn instruction_static_bytes(&mut self) -> Option<usize> {
        self.instruction_statics.pop_front().flatten()
    }

    async fn one_shot_note(&mut self) -> Result<Option<String>, LoopError> {
        Ok(self.one_shot_notes.pop_front().flatten())
    }

    async fn step_reminder(&mut self) -> Result<Option<String>, LoopError> {
        Ok(self.step_reminders.pop_front().flatten())
    }

    async fn may_end_silently(&mut self) -> bool {
        !self.disallow_silent
    }

    async fn has_unread_steers(&mut self, _consumed_steers: &[Id]) -> bool {
        self.unread_steers
    }

    async fn silent_reply_nudge(&mut self, consumed_deliveries: &[Id]) -> Option<String> {
        self.silent_nudge_calls += 1;
        self.nudged_deliveries.push(consumed_deliveries.to_vec());
        self.silent_nudge.take()
    }

    async fn deliveries(&mut self) -> Result<Vec<Delivery>, LoopError> {
        Ok(self.deliveries.pop_front().unwrap_or_default())
    }

    async fn web_search_plan(&mut self) -> Result<Option<WebSearchStepPlan>, LoopError> {
        self.web_search_plan_calls += 1;
        Ok(self.web_search_plans.pop_front().flatten())
    }

    async fn step(
        &mut self,
        step: u32,
        usage: Usage,
        calls: u32,
        skipped: Vec<neha::record::SkippedCall>,
        web_activities: Vec<WebActivityRecord>,
    ) -> Result<(), LoopError> {
        self.record("step")?;
        self.steps.push((step, usage, calls));
        self.step_web_activities.push((step, web_activities));
        self.skipped.push((step, skipped));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn reply(
        &mut self,
        step: u32,
        content: Option<String>,
        reasoning: Option<ReasoningCapture>,
        calls: Vec<RecordedCall>,
        usage: Usage,
        steers: Vec<Id>,
        _deliveries: Vec<Id>,
        _continuation: Option<Continuation>,
        web_activities: Vec<WebActivityRecord>,
    ) -> Result<(), LoopError> {
        self.record("reply")?;
        self.replies.push((step, content, calls, usage));
        self.reply_web_activities.push((step, web_activities));
        self.consumed_steers.push(steers);
        self.reasoning.push((step, reasoning));
        Ok(())
    }

    async fn approve(
        &mut self,
        step: u32,
        call: &RecordedCall,
        action: Id,
        _skipped: &[neha::record::SkippedCall],
        _handoff: bool,
    ) -> Result<Authorization, LoopError> {
        self.record("approve")?;
        self.approvals.push((step, call.tool.clone(), action));
        if self.approve_drains {
            return Err(LoopError::Draining);
        }
        Ok(self
            .decisions
            .pop_front()
            .unwrap_or(Authorization::Allow(Dispatched::default())))
    }

    async fn authorized_action(
        &mut self,
        _action: Id,
        _call: &RecordedCall,
    ) -> Result<Authorization, LoopError> {
        Ok(Authorization::Allow(Dispatched::default()))
    }

    async fn action_started(
        &mut self,
        step: u32,
        action: Id,
        tool: String,
        _arguments: Value,
        _dispatched: &Dispatched,
        skipped: &[neha::record::SkippedCall],
    ) -> Result<(), LoopError> {
        self.record("action_started")?;
        if let Some(reason) = self.refuse_action.take() {
            return Err(LoopError::Refused(reason));
        }
        if self.action_start_drains {
            return Err(LoopError::Draining);
        }
        self.started.push((step, tool, action));
        self.start_skips.push((step, skipped.to_vec()));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn action_finished(
        &mut self,
        step: u32,
        _action: Id,
        _tool: String,
        status: ActionStatus,
        _output: ToolOutput,
        _error: Option<String>,
        picture: Option<Picture>,
        _skipped: &[neha::record::SkippedCall],
    ) -> Result<(), LoopError> {
        self.record("action_finished")?;
        self.finished.push((step, status));
        self.pictures.push(picture);
        Ok(())
    }

    async fn memory(
        &mut self,
        step: u32,
        _call: &RecordedCall,
        request: &tools::MemoryCall,
    ) -> Result<ToolOutput, LoopError> {
        self.record("memory")?;
        self.memories.push((step, request.clone()));

        Ok(ToolOutput::full("{\"memory\":\"remembered\"}"))
    }

    async fn memory_refused(
        &mut self,
        step: u32,
        call: &RecordedCall,
        answer: String,
    ) -> Result<ToolOutput, LoopError> {
        self.record("memory_refused")?;
        self.refusals
            .push((step, call.call.clone(), answer.clone()));

        Ok(ToolOutput::full(answer))
    }

    async fn plan(
        &mut self,
        step: u32,
        _call: &RecordedCall,
        request: &tools::PlanCall,
    ) -> Result<ToolOutput, LoopError> {
        self.record("plan")?;
        self.plans.push((step, request.clone()));

        Ok(ToolOutput::full(tools::plan_output(&request.entries)))
    }

    async fn subagent(
        &mut self,
        step: u32,
        _call: &RecordedCall,
        request: &tools::SubagentCall,
    ) -> Result<ToolOutput, LoopError> {
        self.record("subagent")?;
        self.subagents.push((step, request.clone()));

        Ok(ToolOutput::full(
            "{\"subagent\":\"00000000-0000-0000-0000-000000000000\",\"status\":\"queued\"}",
        ))
    }

    async fn vault(&mut self, step: u32, call: &RecordedCall) -> Result<VaultAnswer, LoopError> {
        self.record("vault")?;
        self.vaults
            .push((step, call.tool.clone(), call.call.clone()));

        Ok(self
            .vault_answers
            .pop_front()
            .unwrap_or_else(|| VaultAnswer::Answered("the Vault answered".to_owned())))
    }

    async fn question(
        &mut self,
        _step: u32,
        _call: &RecordedCall,
    ) -> Result<QuestionAnswer, LoopError> {
        Ok(self
            .question_answers
            .pop_front()
            .unwrap_or_else(|| QuestionAnswer::Answered("the Question answered".to_owned())))
    }

    async fn compact(
        &mut self,
        step: u32,
        messages: &[Message],
        tools: &[ToolSpec],
        mode: CompactionMode,
        retain_tokens: u32,
    ) -> Result<Option<Compaction>, LoopError> {
        self.record("compact")?;
        self.compacted.push((step, messages.to_vec()));
        self.compacted_tools.push(tools.to_vec());
        self.compacted_retention.push(retain_tokens);
        self.compacted_modes.push(mode);

        let outcome = self.compactions.pop_front().unwrap_or(None);
        if outcome.is_some()
            && let Some(reminder) = self.step_reminder_on_compaction.take()
        {
            self.step_reminders.push_front(Some(reminder));
        }
        Ok(outcome)
    }
}

/// The reply of a run that did not wait.
fn reply_outcome(outcome: Result<RunOutcome, LoopError>) -> (String, Usage, bool) {
    match outcome.unwrap() {
        RunOutcome::Reply {
            text,
            usage,
            succeeded,
            ..
        } => (text, usage, succeeded),
        RunOutcome::Waiting { waiting } => panic!("the run waited for {waiting:?}"),
        RunOutcome::Cancelled => panic!("the run was stopped"),
        RunOutcome::Draining => panic!("the run drained"),
        RunOutcome::StandingAside { reason, .. } => {
            panic!("the run stood aside for {reason:?}")
        }
    }
}

/// Why a run stood aside.
fn stood_aside(outcome: Result<RunOutcome, LoopError>) -> Yield {
    match outcome.unwrap() {
        RunOutcome::StandingAside { reason, .. } => reason,
        other => panic!("the run did not stand aside: {other:?}"),
    }
}

/// The action a run waited for.
fn waiting(outcome: Result<RunOutcome, LoopError>) -> WaitingApproval {
    match outcome.unwrap() {
        RunOutcome::Waiting {
            waiting: Waiting::Approval(approval),
        } => approval,
        RunOutcome::Waiting {
            waiting: Waiting::Credential(credential),
        } => panic!("the run waited for a credential: {credential:?}"),
        RunOutcome::Waiting {
            waiting: Waiting::Question(question),
        } => panic!("the run waited for a Question: {question:?}"),
        RunOutcome::Reply { text, .. } => panic!("the run replied {text:?}"),
        RunOutcome::Cancelled => panic!("the run was stopped"),
        RunOutcome::Draining => panic!("the run drained"),
        RunOutcome::StandingAside { reason, .. } => {
            panic!("the run stood aside for {reason:?}")
        }
    }
}

/// The credential request a run waited for.
fn waiting_credential(outcome: Result<RunOutcome, LoopError>) -> WaitingCredential {
    match outcome.unwrap() {
        RunOutcome::Waiting {
            waiting: Waiting::Credential(credential),
        } => credential,
        RunOutcome::Waiting {
            waiting: Waiting::Approval(approval),
        } => panic!("the run waited for an approval: {approval:?}"),
        RunOutcome::Waiting {
            waiting: Waiting::Question(question),
        } => panic!("the run waited for a Question: {question:?}"),
        RunOutcome::Reply { text, .. } => panic!("the run replied {text:?}"),
        RunOutcome::Cancelled => panic!("the run was stopped"),
        RunOutcome::Draining => panic!("the run drained"),
        RunOutcome::StandingAside { reason, .. } => {
            panic!("the run stood aside for {reason:?}")
        }
    }
}

fn reply(text: &str) -> Result<ModelReply, ModelFailure> {
    Ok(ModelReply {
        content: Some(text.to_owned()),
        reasoning: None,
        tool_calls: Vec::new(),
        usage: Usage {
            output: 1,
            ..Usage::default()
        },
        continuation: None,

        web_activities: Vec::new(),
    })
}

fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_string(),
    }
}

fn calls_reply(tool_calls: Vec<ToolCall>) -> Result<ModelReply, ModelFailure> {
    Ok(ModelReply {
        content: None,
        reasoning: None,
        tool_calls,
        usage: Usage {
            output: 2,
            ..Usage::default()
        },
        continuation: None,

        web_activities: Vec::new(),
    })
}

fn call_reply(name: &str, arguments: Value) -> Result<ModelReply, ModelFailure> {
    calls_reply(vec![call("call-1", name, arguments)])
}

fn recorded(id: &str, tool: &str, arguments: Value) -> RecordedCall {
    RecordedCall {
        call: id.to_owned(),
        tool: tool.to_owned(),
        arguments,
        ..RecordedCall::default()
    }
}

/// Resumes the second step, which waited on the call after `from`.
fn resume(calls: Vec<RecordedCall>, from: usize, approved_action: Id) -> Resume {
    Resume {
        step: 2,
        content: None,
        calls,
        from,
        approved_action: Some(approved_action),
        usage: Usage {
            uncached_input: 3,
            output: 7,
            ..Usage::default()
        },
        recovered: false,
        handoff: false,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    }
}

/// The `(tool_call_id, content)` of every tool Message in a request.
fn tool_messages(request: &ModelRequest) -> Vec<(String, String)> {
    request
        .messages
        .iter()
        .filter(|message| message.role == Role::Tool)
        .map(|message| {
            (
                message.tool_call_id.clone().unwrap(),
                message.content.clone().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_final_answer_ends_the_run() {
    let model = FakeModel::with(vec![reply("hello")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "hello");
    assert!(succeeded);
    assert_eq!(usage.output, 1);
    assert_eq!(recorder.steps.len(), 1);
    assert!(recorder.started.is_empty());
    assert_eq!(
        recorder.replies,
        [(
            1,
            Some("hello".to_owned()),
            Vec::new(),
            Usage {
                output: 1,
                ..Usage::default()
            }
        )]
    );
    assert!(recorder.approvals.is_empty());
}

#[tokio::test]
async fn reasoning_is_recorded_for_tool_and_final_steps() {
    let model = FakeModel::with(vec![
        Ok(ModelReply {
            content: Some("let me look".to_owned()),
            reasoning: Some(ReasoningCapture {
                text: Some("tool thought".to_owned()),
                redacted: false,
            }),
            tool_calls: vec![call("call-1", "read_file", json!({"path": "a.txt"}))],
            usage: Usage::default(),
            continuation: None,

            web_activities: Vec::new(),
        }),
        Ok(ModelReply {
            content: Some("done".to_owned()),
            reasoning: Some(ReasoningCapture {
                text: None,
                redacted: true,
            }),
            tool_calls: Vec::new(),
            usage: Usage::default(),
            continuation: None,

            web_activities: Vec::new(),
        }),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.reasoning,
        [
            (
                1,
                Some(ReasoningCapture {
                    text: Some("tool thought".to_owned()),
                    redacted: false,
                })
            ),
            (
                2,
                Some(ReasoningCapture {
                    text: None,
                    redacted: true,
                })
            ),
        ]
    );
}

/// A stop that lands before a step starts runs none of it and reaches no
/// Provider: the check is before the instruction and every other record
/// read of the step, not only before the Model request.
#[tokio::test]
async fn a_stop_before_a_step_never_asks_the_model() {
    let model = FakeModel::with(vec![reply("must not be asked")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        stops: VecDeque::from([true]),
        instructions: VecDeque::from([Some("a new instruction".to_owned())]),
        ..TestRecorder::default()
    };

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await;

    assert!(matches!(outcome, Ok(RunOutcome::Cancelled)), "{outcome:?}");
    assert_eq!(
        recorder.instructions.len(),
        1,
        "a stop before the step must not read the instruction it would send"
    );
    assert!(
        model.requests.lock().unwrap().is_empty(),
        "a stop before the step must reach no Provider"
    );
}

/// A stop that lands while the step reads the record — the instruction,
/// the projection, a compaction — still reaches no Provider: the second
/// check stands between that setup and `Model::complete`.
#[tokio::test]
async fn a_stop_during_step_setup_never_asks_the_model() {
    let model = FakeModel::with(vec![reply("must not be asked")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        stops: VecDeque::from([false, true]),
        ..TestRecorder::default()
    };

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await;

    assert!(matches!(outcome, Ok(RunOutcome::Cancelled)), "{outcome:?}");
    assert!(
        model.requests.lock().unwrap().is_empty(),
        "a stop during the step's setup must reach no Provider"
    );
}

#[tokio::test]
async fn a_tool_call_runs_through_the_computer_and_returns_to_the_model() {
    let model = FakeModel::with(vec![
        call_reply(
            "write_file",
            json!({"path": "hello.txt", "content": "hello neha"}),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(recorder.started[0].1, "write_file");
    assert_eq!(recorder.finished[0].1, ActionStatus::Succeeded);
    assert_eq!(
        recorder.order,
        [
            "reply",
            "approve",
            "action_started",
            "action_finished",
            "step",
            "reply",
            "step",
        ]
    );
    let actions = runtime.actions.lock().unwrap();
    assert_eq!(
        actions[0],
        Action::WriteFile {
            path: "hello.txt".to_owned(),
            content: "hello neha".to_owned(),
        }
    );
    let requests = model.requests.lock().unwrap();
    let second = requests[1].messages.last().unwrap();
    assert_eq!(second.role, crate::model::Role::Tool);
    assert_eq!(second.content.as_deref(), Some("42"));
}

#[tokio::test]
async fn a_picture_an_action_made_reaches_the_record_and_the_model() {
    let picture = Picture {
        media_type: "image/jpeg",
        bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
        width: 1280,
        height: 800,
        display_width: 1280,
        display_height: 800,
    };
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(picture.clone()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_reads_images(true),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.pictures,
        [Some(picture.clone())],
        "the record receives the picture with the action's result"
    );
    let requests = model.requests.lock().unwrap();
    let result = requests[1].messages.last().unwrap();
    assert_eq!(result.role, crate::model::Role::Tool);
    assert_eq!(
        result.pictures,
        vec![picture],
        "the next request carries the picture beside the same result"
    );
}

#[tokio::test]
async fn a_model_that_reads_no_images_gets_no_pixels_while_the_record_keeps_them() {
    // The Model cannot read pixels, so its request carries none: the picture
    // still reaches the record beside the same result (a handoff and the next
    // vision Model need it), but the request pays no image tokens for it.
    let picture = screenshot_picture();
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(picture.clone()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let history = vec![Message::user("start").with_pictures(vec![picture.clone()])];

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.pictures,
        [Some(picture)],
        "the record keeps the picture the action made"
    );
    let requests = model.requests.lock().unwrap();
    assert!(
        requests[0]
            .messages
            .iter()
            .all(|message| message.pictures.is_empty()),
        "a replayed history picture is not sent to a Model that reads no images"
    );
    let result = requests[1].messages.last().unwrap();
    assert_eq!(result.role, crate::model::Role::Tool);
    assert_eq!(
        result.content.as_deref(),
        Some("42\n[this Model does not read images]"),
        "the result's text still reaches the Model, and it is told the picture was omitted"
    );
    assert!(
        result.pictures.is_empty(),
        "the request carries no pixels for a Model that cannot read them"
    );
}

#[tokio::test]
async fn a_picture_still_counts_as_the_observation_when_the_model_reads_no_images() {
    // The handoff guard is about what the Run did, not about what the Model
    // can see: a screen action that made a picture clears it even when the
    // request sheds that picture.
    let model = FakeModel::with(vec![
        call_reply("screenshot", json!({})),
        call_reply(
            "screen_act",
            json!({"actions": [{"kind": "left_click", "x": 10, "y": 20}], "observe": false}),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(screenshot_picture()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        recorder.skipped.iter().all(|(_, calls)| calls.is_empty()),
        "the picture the screenshot made cleared the guard even though the \
         request shed it: {:?}",
        recorder.skipped
    );
    assert_eq!(
        runtime.actions.lock().unwrap().len(),
        2,
        "the screenshot cleared the guard, so the click after it ran"
    );
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .flat_map(|request| request.messages.iter())
            .all(|message| message.pictures.is_empty()),
        "no request carried pixels"
    );
}

#[tokio::test]
async fn every_picture_a_document_render_made_reaches_the_model() {
    let first = Picture {
        media_type: "image/jpeg",
        bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
        width: 1280,
        height: 800,
        display_width: 1280,
        display_height: 800,
    };
    let second = Picture {
        media_type: "image/jpeg",
        bytes: vec![0xff, 0xd8, 0xff, 0xd8].into(),
        width: 640,
        height: 400,
        display_width: 640,
        display_height: 400,
    };
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        pictures: vec![first.clone(), second.clone()],
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_reads_images(true),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    let result = requests[1].messages.last().unwrap();
    assert_eq!(result.role, crate::model::Role::Tool);
    assert_eq!(
        result.pictures,
        vec![first, second],
        "the next request carries every rendered page beside the same result"
    );
}

#[tokio::test]
async fn a_space_call_is_served_by_the_space_and_returns_to_the_model() {
    let model = FakeModel::with(vec![
        call_reply("skill", json!({"name": "weekly-report"})),
        call_reply(
            "run_skill_script",
            json!({"skill": "weekly-report", "script": "collect.sh", "arguments": ["q4"]}),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder
            .started
            .iter()
            .map(|(_, tool, _)| tool.as_str())
            .collect::<Vec<_>>(),
        ["skill", "run_skill_script"]
    );
    assert!(
        recorder
            .finished
            .iter()
            .all(|(_, status)| *status == ActionStatus::Succeeded)
    );
    // The Computer ran nothing: both calls went to the Space.
    assert!(runtime.actions.lock().unwrap().is_empty());
    let served = runtime.served.lock().unwrap();
    assert_eq!(
        served.as_slice(),
        [
            SpaceCall::Skill {
                name: "weekly-report".to_owned(),
                reference: None,
            },
            SpaceCall::Script {
                skill: "weekly-report".to_owned(),
                script: "collect.sh".to_owned(),
                arguments: vec!["q4".to_owned()],
            },
        ]
    );
    let requests = model.requests.lock().unwrap();
    for request in &requests[..2] {
        let names: Vec<&str> = request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(names.contains(&"skill") && names.contains(&"run_skill_script"));
    }
    assert_eq!(
        requests[2].messages.last().unwrap().content.as_deref(),
        Some("the skill body")
    );
}

#[tokio::test]
async fn the_space_names_the_tools_the_model_sees() {
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let extra = ToolSpec {
        name: "mcp__docs__search".to_owned(),
        description: "Search the docs.".to_owned(),
        parameters: json!({"type": "object"}),
    };

    let _ = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100).with_tools(vec![extra]),
    )
    .await;

    let requests = model.requests.lock().unwrap();
    let names: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names, ["mcp__docs__search"]);
}

#[tokio::test]
async fn an_action_that_waits_is_not_started() {
    let model = FakeModel::with(vec![call_reply(
        "shell",
        json!({"command": "rm -rf build"}),
    )]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::that_waits();

    let approval = waiting(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(
        approval,
        WaitingApproval {
            step: 1,
            index: 0,
            call: "call-1".to_owned(),
            tool: "shell".to_owned(),
            arguments: json!({"command": "rm -rf build"}),
            action: recorder.approvals[0].2,
        }
    );
    assert_eq!(recorder.order, ["reply", "approve"]);
    assert!(recorder.started.is_empty());
    assert!(recorder.steps.is_empty(), "the step did not complete");
    assert!(runtime.actions.lock().unwrap().is_empty());
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_reply_continuation_reaches_the_next_step() {
    let continuation = Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "provider".to_owned(),
        model: "model".to_owned(),
        state: json!({"blocks": [{"type": "thinking", "signature": "sig"}]}),
    };
    let model = FakeModel::with(vec![
        Ok(ModelReply {
            content: Some("let me look".to_owned()),
            reasoning: None,
            tool_calls: vec![call("call-7", "read_file", json!({"path": "a.txt"}))],
            usage: Usage::default(),
            continuation: Some(continuation.clone()),

            web_activities: Vec::new(),
        }),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].continuation, None);
    assert_eq!(requests[1].continuation, Some(continuation));
}

#[tokio::test]
async fn a_normalized_call_id_drops_the_native_continuation() {
    let continuation = Continuation {
        protocol: "openai_responses".to_owned(),
        provider: "provider".to_owned(),
        model: "model".to_owned(),
        state: json!({"items": [{"type": "reasoning", "id": "rs_1"}]}),
    };
    let model = FakeModel::with(vec![
        Ok(ModelReply {
            content: Some("let me look".to_owned()),
            reasoning: None,
            tool_calls: vec![call("   ", "read_file", json!({"path": "a.txt"}))],
            usage: Usage::default(),
            continuation: Some(continuation),

            web_activities: Vec::new(),
        }),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    // The record keeps the normalized id.
    assert_eq!(recorder.replies[0].2[0].call, "call-1-0");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].continuation, None,
        "a normalized call id drops the native continuation that pairs the raw id"
    );
    // The live assistant turn and the tool result answer under one id.
    let assistant = requests[1]
        .messages
        .iter()
        .find(|message| message.role == Role::Assistant && !message.tool_calls.is_empty())
        .expect("the assistant turn is in the next request");
    assert_eq!(assistant.tool_calls[0].id, "call-1-0");
    assert_eq!(
        tool_messages(&requests[1]),
        [("call-1-0".to_owned(), "42".to_owned())]
    );
}

#[tokio::test]
async fn a_reply_is_recorded_before_its_actions_are_approved() {
    let model = FakeModel::with(vec![
        Ok(ModelReply {
            content: Some("let me look".to_owned()),
            reasoning: None,
            tool_calls: vec![call("call-7", "read_file", json!({"path": "a.txt"}))],
            usage: Usage {
                output: 3,
                ..Usage::default()
            },
            continuation: None,

            web_activities: Vec::new(),
        }),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert_eq!(
        recorder.replies,
        [
            (
                1,
                Some("let me look".to_owned()),
                vec![recorded("call-7", "read_file", json!({"path": "a.txt"}))],
                Usage {
                    output: 3,
                    ..Usage::default()
                },
            ),
            (
                2,
                Some("done".to_owned()),
                Vec::new(),
                Usage {
                    output: 1,
                    ..Usage::default()
                },
            )
        ]
    );
    // The action the Space approves is the one that starts.
    assert_eq!(recorder.approvals.len(), 1);
    assert_eq!(
        recorder.approvals[0],
        (1, "read_file".to_owned(), recorder.started[0].2)
    );
}

#[tokio::test]
async fn a_record_that_cannot_hold_an_approval_stops_the_loop() {
    let model = FakeModel::with(vec![call_reply("shell", json!({"command": "ls"}))]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        fail_at: Some("approve"),
        ..TestRecorder::default()
    };

    let error = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await;

    assert!(matches!(error, Err(LoopError::Record(_))));
    assert_eq!(recorder.order, ["reply", "approve"]);
    assert!(recorder.started.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_resumed_step_runs_the_approved_action_under_its_id() {
    let approved_action = Id::new();
    let calls = vec![
        recorded(
            "call-1",
            "write_file",
            json!({"path": "a.txt", "content": "a"}),
        ),
        recorded("call-2", "read_file", json!({"path": "a.txt"})),
        recorded("call-3", "list_files", json!({"path": "."})),
    ];
    // The Space rebuilt the first call's result at the end of the history.
    let history = vec![Message::tool_result("call-1", "wrote a.txt")];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100).with_resume(resume(calls, 1, approved_action)),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.replies,
        [(
            3,
            Some("done".to_owned()),
            Vec::new(),
            Usage {
                output: 1,
                ..Usage::default()
            }
        )],
        "the resumed step's final reply is recorded"
    );
    // The approved action keeps its id and is not asked for again.
    assert_eq!(
        recorder.started[0],
        (2, "read_file".to_owned(), approved_action)
    );
    assert_eq!(recorder.finished[0].1, ActionStatus::Succeeded);
    // A later action asks, and runs under the id it was asked with.
    assert_eq!(recorder.approvals.len(), 1);
    assert_eq!(recorder.approvals[0].1, "list_files");
    assert_eq!(recorder.started[1].2, recorder.approvals[0].2);
    assert_eq!(
        recorder.order,
        [
            "action_started",
            "action_finished",
            "approve",
            "action_started",
            "action_finished",
            "step",
            "reply",
            "step",
        ]
    );
    // Step numbering continues from the resumed step.
    assert_eq!(
        recorder.steps,
        [
            (2, resume(Vec::new(), 0, approved_action).usage, 3),
            (3, reply("done").unwrap().usage, 0),
        ]
    );
    assert_eq!(
        usage,
        resume(Vec::new(), 0, approved_action).usage + reply("done").unwrap().usage
    );
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [
            Action::ReadFile {
                path: "a.txt".to_owned(),
                offset: None,
                limit: None,
            },
            Action::ListFiles {
                path: ".".to_owned(),
            },
        ]
    );
    // The Model sees the reply's calls, then every result in order.
    let requests = model.requests.lock().unwrap();
    let messages = &requests[0].messages;
    assert_eq!(
        messages[1].tool_calls,
        [
            ToolCall {
                id: "call-1".to_owned(),
                name: "write_file".to_owned(),
                arguments: json!({"path": "a.txt", "content": "a"}).to_string(),
            },
            ToolCall {
                id: "call-2".to_owned(),
                name: "read_file".to_owned(),
                arguments: json!({"path": "a.txt"}).to_string(),
            },
            ToolCall {
                id: "call-3".to_owned(),
                name: "list_files".to_owned(),
                arguments: json!({"path": "."}).to_string(),
            },
        ]
    );
    assert_eq!(
        tool_messages(&requests[0]),
        [
            ("call-1".to_owned(), "wrote a.txt".to_owned()),
            ("call-2".to_owned(), "42".to_owned()),
            ("call-3".to_owned(), "42".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_resumed_approved_legacy_app_call_runs_under_the_current_app_offer() {
    let approved_action = Id::new();
    let calls = vec![recorded(
        "call-1",
        "app_click",
        json!({"target": "@snap-1:e4"}),
    )];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::app_specs())
                .with_resume(resume(calls, 0, approved_action)),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.started,
        [(2, "app_click".to_owned(), approved_action)],
        "the recorded legacy call keeps its identifier and runs under the current application tools"
    );
    assert!(
        recorder.approvals.is_empty(),
        "the answered call asks for no second card"
    );
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::Screen {
            command: neha::computer::ScreenCommand::AppClick {
                target: "@snap-1:e4".to_owned(),
            },
        }]
    );
}

#[tokio::test]
async fn a_later_call_of_a_resumed_step_asks_again() {
    let approved_action = Id::new();
    let calls = vec![
        recorded(
            "call-1",
            "write_file",
            json!({"path": "a.txt", "content": "a"}),
        ),
        recorded("call-2", "shell", json!({"command": "rm -rf build"})),
    ];
    let model = FakeModel::with(Vec::new());
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::that_waits();

    let approval = waiting(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_resume(resume(
                calls,
                0,
                approved_action,
            )),
        )
        .await,
    );

    assert_eq!(
        approval,
        WaitingApproval {
            step: 2,
            index: 1,
            call: "call-2".to_owned(),
            tool: "shell".to_owned(),
            arguments: json!({"command": "rm -rf build"}),
            action: recorder.approvals[0].2,
        }
    );
    assert_ne!(approval.action, approved_action);
    assert_eq!(
        recorder.started,
        [(2, "write_file".to_owned(), approved_action)]
    );
    assert_eq!(recorder.finished.len(), 1);
    assert_eq!(
        recorder.order,
        ["action_started", "action_finished", "approve"]
    );
    assert!(recorder.steps.is_empty(), "the step did not complete");
    assert!(model.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_call_stays_refused_after_a_resume() {
    // The Model repeated a field. The strict parse refuses the call, but
    // the JSON the record keeps has lost the duplicate and would parse.
    let raw = r#"{"path":"b.txt","content":"a","content":"b"}"#;
    let refusal = crate::tools::parse("write_file", raw).unwrap_err();
    let model = FakeModel::with(vec![calls_reply(vec![
        call("call-1", "read_file", json!({"path": "a.txt"})),
        ToolCall {
            id: "call-2".to_owned(),
            name: "write_file".to_owned(),
            arguments: raw.to_owned(),
        },
    ])]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::that_waits();

    let approval = waiting(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(approval.index, 0);
    let calls = recorder.replies[0].2.clone();
    assert_eq!(calls[1].refused, Some(refusal.clone()));
    assert_eq!(calls[1].arguments, json!({"path": "b.txt", "content": "b"}));

    // The User allowed the first call; the run resumes with both to do.
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_resume(resume(
                calls,
                0,
                approval.action,
            )),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert_eq!(
        recorder.started[0],
        (2, "read_file".to_owned(), approval.action)
    );
    // The refused call is neither asked nor run, and fails as it did.
    assert_eq!(recorder.started[1].1, "write_file");
    assert_ne!(recorder.started[1].2, approval.action);
    assert!(recorder.approvals.is_empty());
    assert_eq!(recorder.finished[1].1, ActionStatus::Failed);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::ReadFile {
            path: "a.txt".to_owned(),
            offset: None,
            limit: None,
        }]
    );
    assert_eq!(
        tool_messages(&model.requests.lock().unwrap()[0]),
        [
            ("call-1".to_owned(), "42".to_owned()),
            ("call-2".to_owned(), refusal),
        ]
    );
}

#[tokio::test]
async fn a_refused_call_never_takes_the_approved_action() {
    // A refused call cannot have been approved; a resume that says so
    // still runs nothing and leaves the approved identifier unused.
    let approved_action = Id::new();
    let refusal = "the content is larger than 65536 bytes";
    let calls = vec![RecordedCall {
        refused: Some(refusal.to_owned()),
        ..recorded(
            "call-1",
            "write_file",
            json!({"truncated": true, "bytes": 200_000}),
        )
    }];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_resume(resume(
                calls,
                0,
                approved_action,
            )),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(recorder.started[0].1, "write_file");
    assert_ne!(recorder.started[0].2, approved_action);
    assert!(recorder.approvals.is_empty());
    assert_eq!(recorder.finished[0].1, ActionStatus::Failed);
    assert!(runtime.actions.lock().unwrap().is_empty());
    assert_eq!(
        tool_messages(&model.requests.lock().unwrap()[0]),
        [("call-1".to_owned(), refusal.to_owned())]
    );
}

#[tokio::test]
async fn a_reply_that_repeats_a_call_identifier_fails_the_run() {
    // Two calls under one identifier, and a Model identifier that equals
    // the one the loop gives a call the Model left without one.
    for (ids, repeated) in [
        (["call-1", "call-1"], "call-1"),
        (["call-1-1", ""], "call-1-1"),
    ] {
        let model = FakeModel::with(vec![calls_reply(vec![
            call(ids[0], "read_file", json!({"path": "a.txt"})),
            call(ids[1], "read_file", json!({"path": "b.txt"})),
        ])]);
        let runtime = FakeRuntime::default();
        let mut recorder = TestRecorder::default();

        let error = run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await;

        assert!(
            matches!(&error, Err(LoopError::RepeatedCall(id)) if id == repeated),
            "{ids:?}: {error:?}"
        );
        assert!(recorder.order.is_empty(), "nothing is recorded");
        assert!(runtime.actions.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_recovered_step_with_every_result_continues_without_running_again() {
    let calls = vec![
        recorded(
            "call-1",
            "write_file",
            json!({"path": "a.txt", "content": "a"}),
        ),
        recorded("call-2", "read_file", json!({"path": "a.txt"})),
    ];
    let usage_for_resume = Usage {
        output: 3,
        ..Usage::default()
    };
    let history = vec![
        Message::tool_result("call-1", "wrote a.txt"),
        Message::tool_result("call-2", "a"),
    ];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100).with_resume(Resume {
                step: 2,
                content: Some("working".to_owned()),
                calls,
                from: 2,
                approved_action: None,
                usage: usage_for_resume,
                recovered: true,
                handoff: false,
                skipped: Vec::new(),
                observation_recorded: false,
                continuation: None,
                web_activities: Vec::new(),
            }),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(recorder.started.is_empty(), "no recorded action runs again");
    assert!(recorder.approvals.is_empty(), "no recorded call asks again");
    assert_eq!(
        recorder.steps,
        [
            (2, usage_for_resume, 2),
            (3, reply("done").unwrap().usage, 0),
        ]
    );
}

#[tokio::test]
async fn a_resumed_step_with_repeated_identifiers_fails_the_run() {
    let calls = vec![
        recorded("call-1", "read_file", json!({"path": "a.txt"})),
        recorded("call-1", "read_file", json!({"path": "b.txt"})),
    ];
    let model = FakeModel::with(Vec::new());
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let error = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100).with_resume(resume(calls, 0, Id::new())),
    )
    .await;

    assert!(matches!(&error, Err(LoopError::RepeatedCall(id)) if id == "call-1"));
    assert!(recorder.order.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
}

#[test]
fn a_call_the_model_left_without_an_id_answers_under_its_position() {
    assert_eq!(call_id("", 3, 0), "call-3-0");
    assert_eq!(call_id("call-9", 1, 2), "call-9");
    assert_eq!(call_id("call-3-0", 3, 0), "call-3-0");
}

#[test]
fn a_blank_call_id_gets_the_stable_fallback() {
    assert_eq!(call_id("", 1, 0), "call-1-0");
    assert_eq!(call_id("   ", 2, 3), "call-2-3");
    assert_eq!(call_id("call-abc", 1, 0), "call-abc");
}

#[tokio::test]
async fn the_space_can_rebuild_the_id_of_an_id_less_call() {
    let model = FakeModel::with(vec![
        calls_reply(vec![call("   ", "list_files", json!({"path": "."}))]),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    let recorded = &recorder.replies[0].2[0];
    assert_eq!(recorded.call, "call-1-0");
    assert_eq!(
        tool_messages(&model.requests.lock().unwrap()[1]),
        [("call-1-0".to_owned(), "42".to_owned())]
    );
    assert_eq!(call_id(&recorded.call, 1, 0), "call-1-0");
}

#[tokio::test]
async fn an_action_whose_result_never_returned_ends_the_run() {
    let model = FakeModel::with(vec![
        call_reply(
            "write_file",
            json!({"path": "hello.txt", "content": "hello neha"}),
        ),
        reply("the Model must not be asked again"),
    ]);
    let runtime = FakeRuntime::lost();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert!(!succeeded);
    assert_eq!(text, "I lost my Computer before the action returned.");
    assert_eq!(recorder.finished[0].1, ActionStatus::Unknown);
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn every_tool_call_in_a_step_runs_and_returns() {
    let calls = Ok(ModelReply {
        content: None,
        reasoning: None,
        tool_calls: vec![
            ToolCall {
                id: "call-1".to_owned(),
                name: "write_file".to_owned(),
                arguments: json!({"path": "a.txt", "content": "a"}).to_string(),
            },
            ToolCall {
                id: "call-2".to_owned(),
                name: "read_file".to_owned(),
                arguments: json!({"path": "a.txt"}).to_string(),
            },
        ],
        usage: Usage {
            output: 2,
            ..Usage::default()
        },
        continuation: None,

        web_activities: Vec::new(),
    });
    let model = FakeModel::with(vec![calls, reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (_, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(recorder.started.len(), 2);
    assert_eq!(recorder.finished.len(), 2);
    let requests = model.requests.lock().unwrap();
    let tool_messages = requests[1]
        .messages
        .iter()
        .filter(|message| message.role == crate::model::Role::Tool)
        .count();
    assert_eq!(tool_messages, 2);
    assert_eq!(
        requests[1].messages.last().unwrap().tool_call_id.as_deref(),
        Some("call-2")
    );
}

#[tokio::test]
async fn an_unknown_tool_is_recorded_and_returned_to_the_model() {
    let model = FakeModel::with(vec![
        call_reply("no_such_tool", json!({"x": 1})),
        reply("the tool did not exist"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (_, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(recorder.started[0].1, "no_such_tool");
    assert_eq!(recorder.finished[0].1, ActionStatus::Failed);
    assert!(
        recorder.approvals.is_empty(),
        "a call that runs nothing asks nobody"
    );
    assert_eq!(
        recorder.replies[0].2[0].refused.as_deref(),
        Some("there is no tool named no_such_tool"),
        "the record says why the call was refused"
    );
    let requests = model.requests.lock().unwrap();
    let tool_message = requests[1]
        .messages
        .iter()
        .find(|message| message.role == crate::model::Role::Tool)
        .unwrap();
    assert!(
        tool_message
            .content
            .as_deref()
            .unwrap()
            .contains("no tool named"),
        "{tool_message:?}"
    );
}

#[tokio::test]
async fn bad_arguments_are_returned_to_the_model() {
    let mut reply_with_bad_arguments = call_reply("write_file", json!({}));
    if let Ok(reply) = &mut reply_with_bad_arguments {
        reply.tool_calls[0].arguments = "not json".to_owned();
    }
    let model = FakeModel::with(vec![reply_with_bad_arguments, reply("bad call")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (_, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(recorder.finished[0].1, ActionStatus::Failed);
    assert!(
        recorder.approvals.is_empty(),
        "a call that runs nothing asks nobody"
    );
    let requests = model.requests.lock().unwrap();
    let tool_message = requests[1]
        .messages
        .iter()
        .find(|message| message.role == crate::model::Role::Tool)
        .unwrap();
    assert!(
        tool_message
            .content
            .as_deref()
            .unwrap()
            .contains("expected"),
        "{tool_message:?}"
    );
}

#[tokio::test]
async fn a_model_failure_becomes_a_failure_message() {
    let model = FakeModel::with(vec![Err(ModelFailure {
        code: neha::error::ErrorCode::Unavailable,
        detail: "down".to_owned(),
        partial_text: None,
        error_code: None,
        usage: Box::new(Usage {
            uncached_input: 40,
            output: 12,
            ..Usage::default()
        }),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    })]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert!(!succeeded);
    assert!(text.contains("down"));
    assert_eq!(usage.budgeted(), 52);
    assert!(recorder.steps.is_empty());
}

#[tokio::test]
async fn prose_truncation_single_continuation_stitches_into_single_reply() {
    // D1=A: a truncated long prose reply continues silently in the same Run
    // and stitches into one reply, with top-level continuation None and no
    // stream reset (streamed prose stays intact).
    let model = FakeModel::with(vec![
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some("First part of a long answer with overlap".to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage {
                output: 10,
                ..Usage::default()
            }),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
        reply("overlap continues to the end."),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let mut request = RunRequest::new("system", vec![Message::user("write a lot")], 100);
    request.continuation = Some(Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "p".to_owned(),
        model: "m".to_owned(),
        state: json!({"blocks": []}),
    });

    let outcome = run(&runtime, &model, &mut recorder, request).await.unwrap();
    let RunOutcome::Reply {
        text,
        usage,
        succeeded,
        error_code,
        ..
    } = outcome
    else {
        panic!("unexpected outcome");
    };
    assert!(succeeded);
    assert_eq!(error_code, None);
    assert_eq!(
        text,
        "First part of a long answer with overlap continues to the end."
    );
    assert_eq!(usage.output, 11);
    assert_eq!(recorder.replies.len(), 1, "one stitched reply is recorded");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].continuation, None);
    assert_eq!(*model.stream_resets.lock().unwrap(), 0);
    let last = requests[1].messages.last().unwrap();
    assert_eq!(last.role, Role::User);
    assert!(last.content.as_deref().unwrap().contains("cut off"));
    let assistant = &requests[1].messages[requests[1].messages.len() - 2];
    assert_eq!(assistant.role, Role::Assistant);
    assert_eq!(
        assistant.content.as_deref(),
        Some("First part of a long answer with overlap")
    );
}

#[tokio::test]
async fn prose_truncation_two_continuations_stitch_into_single_reply() {
    let truncated = |text: &str| {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some(text.to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        })
    };
    let model = FakeModel::with(vec![
        truncated("alpha beta gamma delta epsilon zeta"),
        truncated("beta gamma delta epsilon zeta eta theta iota kappa lambda"),
        reply("lambda mu nu xi omicron pi"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );
    assert!(succeeded);
    assert_eq!(
        text,
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert_eq!(recorder.replies.len(), 1);
}

#[tokio::test]
async fn a_truncated_failure_keeps_its_generated_text_as_the_reply() {
    // After the two in-run continuations are spent, the accumulated prose is
    // preserved as the final reply text (never replaced by an error sentence).
    let truncated = |text: &str| {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some(text.to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        })
    };
    let model = FakeModel::with(vec![
        truncated("first chunk of prose "),
        truncated("second chunk of prose with enough progress "),
        truncated("third chunk of prose with enough progress too "),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();

    match outcome {
        RunOutcome::Reply {
            text,
            succeeded,
            error_code,
            error,
            ..
        } => {
            assert_eq!(
                text,
                "first chunk of prose second chunk of prose with enough progress third chunk of prose with enough progress too "
            );
            assert!(!succeeded);
            assert_eq!(error_code, Some(neha::model::RunFailureCode::Truncated));
            assert_eq!(
                error.as_deref(),
                Some("I could not answer: the Provider cut the reply at its output limit")
            );
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    assert_eq!(model.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn prose_truncation_accepts_short_normal_completion_ending() {
    // Progress guard only stops a *re-truncation*; a normal Ok reply that adds
    // only a few ending characters is accepted.
    let model = FakeModel::with(vec![
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some("A long paragraph that stops right before".to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
        reply(" the end"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "A long paragraph that stops right before the end");
    assert_eq!(model.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn prose_truncation_stops_early_on_no_progress_repeat_and_keeps_prose() {
    let truncated = |text: &str, output: u64| {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some(text.to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage {
                output,
                ..Usage::default()
            }),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        })
    };
    let model = FakeModel::with(vec![
        truncated("first substantive paragraph that goes on and on", 11),
        truncated("on and on", 7),
        reply("unreachable"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", vec![Message::user("go")], 100),
    )
    .await
    .unwrap();
    let RunOutcome::Reply {
        text,
        usage,
        succeeded,
        error_code,
        ..
    } = outcome
    else {
        panic!("unexpected outcome");
    };
    assert!(!succeeded);
    assert_eq!(error_code, Some(neha::model::RunFailureCode::Truncated));
    assert_eq!(text, "first substantive paragraph that goes on and on");
    assert_eq!(
        usage.output, 18,
        "both truncated calls are billed exactly once"
    );
    assert_eq!(
        model.requests.lock().unwrap().len(),
        2,
        "the repeat truncation with <16 new chars stops after one continuation"
    );
}

#[tokio::test]
async fn prose_truncation_exhausted_or_later_error_preserves_accumulated_prose() {
    // 2 continuations exhausted -> accumulated prose kept.
    let truncated = |text: &str| {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some(text.to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        })
    };
    let model = FakeModel::with(vec![
        truncated("segment one is here "),
        truncated("segment two is here plus more text "),
        truncated("segment three is here plus even more text "),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );
    assert!(!succeeded);
    assert!(text.starts_with("segment one is here"));
    assert!(text.contains("segment two is here"));
    assert!(text.contains("segment three is here"));

    // A later non-truncation error (StreamEnded) still keeps the prefix.
    let model = FakeModel::with(vec![
        truncated("prefix text that must survive "),
        Err(ModelFailure {
            code: neha::error::ErrorCode::Unavailable,
            detail: "the Provider closed the stream before the reply was complete".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::StreamEnded),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
    ]);
    let mut recorder = TestRecorder::default();
    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", vec![Message::user("go")], 100),
    )
    .await
    .unwrap();
    let RunOutcome::Reply {
        text,
        succeeded,
        error_code,
        ..
    } = outcome
    else {
        panic!("unexpected outcome");
    };
    assert!(!succeeded);
    assert_eq!(error_code, Some(neha::model::RunFailureCode::StreamEnded));
    assert_eq!(
        text, "prefix text that must survive ",
        "a later error keeps the accumulated prose instead of an error sentence"
    );
}

#[tokio::test]
async fn budget_after_prose_truncation_keeps_prose_and_budget_error() {
    let model = FakeModel::with(vec![Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "the Provider cut the reply at its output limit".to_owned(),
        partial_text: Some("accumulated prose kept as the reply".to_owned()),
        error_code: Some(neha::model::RunFailureCode::Truncated),
        usage: Box::new(Usage {
            output: 5,
            ..Usage::default()
        }),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    })]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        budget_exceeded_on_call: Some(3),
        ..TestRecorder::default()
    };

    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", vec![Message::user("write a lot")], 100),
    )
    .await
    .unwrap();
    let RunOutcome::Reply {
        text,
        succeeded,
        error_code,
        error,
        ..
    } = outcome
    else {
        panic!("unexpected outcome");
    };
    let budget_message = BudgetExceeded::WallClock {
        elapsed: Duration::from_secs(61),
        limit: Duration::from_secs(60),
    }
    .message();
    assert_eq!(text, "accumulated prose kept as the reply");
    assert!(!succeeded);
    assert_eq!(
        error_code,
        Some(neha::model::RunFailureCode::BudgetExceeded)
    );
    assert_eq!(
        error.as_deref(),
        Some(budget_message.as_str()),
        "the real budget reason stays in error so the UI does not replace the kept prose"
    );
    assert_ne!(error.as_deref(), Some(text.as_str()));
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn prose_continuation_tool_truncation_retry_does_not_duplicate_old_draft() {
    let model = FakeModel::with(vec![
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some("OLD DRAFT ".to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: Some("present_widget".to_owned()),
            partial_reasoning: None,
        }),
        reply("Complete fresh answer from scratch."),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "Complete fresh answer from scratch.");
    assert!(
        !text.contains("OLD DRAFT"),
        "the old draft is not duplicated: {text}"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| message.content.as_deref() == Some("OLD DRAFT ")),
        "the continuation request carried the draft"
    );
    assert!(
        !requests[2]
            .messages
            .iter()
            .any(|message| message.content.as_deref() == Some("OLD DRAFT ")),
        "the rebuilt tool-truncation request starts from the raw history"
    );
}

#[tokio::test]
async fn prose_continuation_empty_or_no_reply_finishes_with_accumulated_prose_without_nudge() {
    let blank = Ok(ModelReply {
        content: Some("   ".to_owned()),
        reasoning: None,
        tool_calls: Vec::new(),
        usage: Usage::default(),
        continuation: None,
        web_activities: Vec::new(),
    });
    for (label, second_reply) in [("sentinel", silent_reply()), ("blank", blank)] {
        let model = FakeModel::with(vec![
            Err(ModelFailure {
                code: neha::error::ErrorCode::InvalidArgument,
                detail: "the Provider cut the reply at its output limit".to_owned(),
                partial_text: Some("First part of the answer.".to_owned()),
                error_code: Some(neha::model::RunFailureCode::Truncated),
                usage: Box::new(Usage::default()),
                context_too_large: false,
                budget_exceeded: false,
                truncated_tool_call: false,
                truncated_tool_name: None,
                partial_reasoning: None,
            }),
            second_reply,
        ]);
        let runtime = FakeRuntime::default();
        let mut recorder = TestRecorder {
            disallow_silent: true,
            silent_nudge: Some("the silent nudge must not be asked".to_owned()),
            ..TestRecorder::default()
        };

        let (text, _, succeeded) = reply_outcome(
            run(
                &runtime,
                &model,
                &mut recorder,
                RunRequest::new("system", vec![Message::user("go")], 100),
            )
            .await,
        );

        assert_eq!(text, "First part of the answer.", "{label}");
        assert!(succeeded, "{label}");
        assert_eq!(
            model.requests.lock().unwrap().len(),
            2,
            "{label}: no silent-nudge retry is made"
        );
        assert_eq!(recorder.silent_nudge_calls, 0, "{label}");
        assert_eq!(*model.stream_resets.lock().unwrap(), 0, "{label}");
    }
}

#[tokio::test]
async fn prose_continuation_is_not_preempted_by_steer() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ProseContinuationModel {
        calls: AtomicUsize,
        requests: Mutex<Vec<ModelRequest>>,
        stream_resets: Mutex<usize>,
    }

    impl Model for ProseContinuationModel {
        async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelFailure> {
            let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
            self.requests.lock().unwrap().push(request);
            if attempt == 0 {
                // Yield once so `race_model_or_preempt` polls the steer waiter
                // on Attempt 1, proving preemption is active before prose is
                // accumulated and disabled on Attempt 2.
                tokio::task::yield_now().await;
                return Err(ModelFailure {
                    code: neha::error::ErrorCode::InvalidArgument,
                    detail: "the Provider cut the reply at its output limit".to_owned(),
                    partial_text: Some("Draft A".to_owned()),
                    error_code: Some(neha::model::RunFailureCode::Truncated),
                    usage: Box::new(Usage::default()),
                    context_too_large: false,
                    budget_exceeded: false,
                    truncated_tool_call: false,
                    truncated_tool_name: None,
                    partial_reasoning: None,
                });
            }
            // Yield so a steer preemption race would win if enabled.
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            Ok(ModelReply {
                content: Some(" + finish".to_owned()),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: Usage::default(),
                continuation: None,
                web_activities: Vec::new(),
            })
        }

        fn reset_text_stream(&self) {
            *self.stream_resets.lock().unwrap() += 1;
        }
    }

    let model = ProseContinuationModel {
        calls: AtomicUsize::new(0),
        requests: Mutex::new(Vec::new()),
        stream_resets: Mutex::new(0),
    };
    let mut recorder = TestRecorder {
        preempt_triggers: Mutex::new(VecDeque::from([false, true])),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "Draft A + finish");
    assert_eq!(
        recorder.preempt_seen.lock().unwrap().len(),
        1,
        "wait_for_steer_preemption must not be called on prose continuation attempt"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 2);
    assert_eq!(*model.stream_resets.lock().unwrap(), 0);
}

#[tokio::test]
async fn prose_continuation_overflow_recovery_resets_stream_and_replaces_stale_draft() {
    let truncated = |partial: &str| {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some(partial.to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        })
    };

    for (label, overflow_compaction) in [
        ("compaction", Some(compaction(vec![Message::user("short")]))),
        ("slim", None),
    ] {
        // Attempt 1 truncates prose ("Draft A "), attempt 2 hits overflow and
        // drops the carried draft (resetting the stream), attempt 3 truncates a
        // fresh short draft ("Fresh", < MIN_PROSE_CONTINUATION_PROGRESS_CHARS)
        // which must replace the abandoned draft without tripping no-progress,
        // and attempt 4 finishes cleanly.
        let model = FakeModel::with(vec![
            truncated("Draft A "),
            too_large(),
            truncated("Fresh"),
            reply(" finish"),
        ]);
        let runtime = FakeRuntime::default();
        let mut recorder = TestRecorder {
            compactions: VecDeque::from([overflow_compaction]),
            ..TestRecorder::default()
        };
        let history = vec![
            Message::user("x".repeat(400)),
            Message::tool_result_with_pictures(
                "call-a",
                "A".repeat(12_000),
                vec![screenshot_picture()],
            ),
        ];
        let request = RunRequest::new("system", history, 100)
            .with_context_window(1_000_000)
            .with_reads_images(true);

        let (text, _, succeeded) =
            reply_outcome(run(&runtime, &model, &mut recorder, request).await);

        assert!(succeeded, "{label}");
        assert_eq!(text, "Fresh finish", "{label}");
        assert!(
            !text.contains("Draft A"),
            "{label}: abandoned draft must not be stitched: {text}"
        );
        assert_eq!(*model.stream_resets.lock().unwrap(), 1, "{label}");
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 4, "{label}");
        assert!(
            !requests[2]
                .messages
                .iter()
                .any(|message| message.content.as_deref() == Some("Draft A ")),
            "{label}: overflow recovery drops the carried prose draft"
        );
        assert!(
            requests[3]
                .messages
                .iter()
                .any(|message| message.content.as_deref() == Some("Fresh")),
            "{label}: continuation after fresh truncation carries only the fresh draft"
        );
    }
}

#[tokio::test]
async fn prose_continuation_tool_retry_then_prose_truncation_drops_old_draft() {
    let model = FakeModel::with(vec![
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some("OLD DRAFT ".to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: Some("present_widget".to_owned()),
            partial_reasoning: None,
        }),
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: Some("FRESH PARTIAL".to_owned()),
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );

    assert!(!succeeded);
    assert_eq!(text, "FRESH PARTIAL");
    assert!(
        !text.contains("OLD DRAFT"),
        "the abandoned draft must not be prepended: {text}"
    );
    assert_eq!(*model.stream_resets.lock().unwrap(), 1);
    assert_eq!(model.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn present_widget_truncation_hint_guides_compact_or_page_fallback() {
    let model = FakeModel::with(vec![
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: Some("present_widget".to_owned()),
            partial_reasoning: None,
        }),
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: Some("present_widget".to_owned()),
            partial_reasoning: None,
        }),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let tools = vec![
        tool_spec("present_widget"),
        tool_spec(neha::tool::WRITE_FILE),
    ];

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("draw")], 100).with_tools(tools),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let first = requests[1]
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .unwrap();
    assert!(first.contains("present_widget"), "{first}");
    assert!(first.contains("write_file"), "{first}");
    assert!(first.contains("neha page save"), "{first}");
    let second = requests[2]
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .unwrap();
    assert!(second.contains("concise written answer"), "{second}");
    assert!(!second.contains("write_file(..., append: true)"));
    assert!(
        *model.stream_resets.lock().unwrap() >= 2,
        "discarded tool truncation retries reset the text stream"
    );
}

#[tokio::test]
async fn pure_thinking_second_retry_tightens_prompt_without_changing_thinking_level() {
    let truncated = || {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: false,
            truncated_tool_name: None,
            partial_reasoning: Some("elaborate reasoning draft".into()),
        })
    };
    let model = FakeModel::with(vec![truncated(), truncated(), reply("answer")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let level = Some(neha::surface::ThinkingLevel::High);

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("think hard")], 100).with_thinking(level),
        )
        .await,
    );

    assert_eq!(text, "answer");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for request in requests.iter() {
        assert_eq!(
            request.thinking, level,
            "the user's thinking level is never silently lowered"
        );
    }
    let second = requests[2]
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .unwrap();
    assert!(second.contains("Stop expanding your reasoning"), "{second}");
    assert!(second.contains("<prior-reasoning-draft>"), "{second}");
}

#[tokio::test]
async fn web_activities_with_empty_text_nudges_once_in_run() {
    let activity = WebActivityRecord::search(
        vec!["rust news".to_owned()],
        vec![WebSource::new("Rust", "https://example.com/rust", None)],
    );
    let empty_with_activity = || {
        Ok(ModelReply {
            content: Some("   ".to_owned()),
            reasoning: None,
            tool_calls: Vec::new(),
            usage: Usage {
                output: 1,
                ..Usage::default()
            },
            continuation: None,
            web_activities: vec![activity.clone()],
        })
    };
    let model = FakeModel::with(vec![empty_with_activity(), reply("Here is the news.")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("news?")], 100),
        )
        .await,
    );

    assert_eq!(text, "Here is the news.");
    assert!(succeeded);
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let nudge = requests[1]
            .messages
            .last()
            .and_then(|message| message.content.as_deref())
            .unwrap();
        assert!(nudge.contains("web searches"), "{nudge}");
        assert!(nudge.contains("NO_REPLY"), "{nudge}");
        assert_eq!(*model.stream_resets.lock().unwrap(), 1);
    }

    // A second empty reply ends as EmptyReply, with no further nudge.
    let model = FakeModel::with(vec![empty_with_activity(), empty_with_activity()]);
    let mut recorder = TestRecorder::default();
    let outcome = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", vec![Message::user("news?")], 100),
    )
    .await
    .unwrap();
    let RunOutcome::Reply {
        succeeded,
        error_code,
        ..
    } = outcome
    else {
        panic!("unexpected outcome");
    };
    assert!(!succeeded);
    assert_eq!(error_code, Some(neha::model::RunFailureCode::EmptyReply));
    assert_eq!(model.requests.lock().unwrap().len(), 2);
}

fn tool_spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: String::new(),
        parameters: json!({"type": "object", "properties": {}}),
    }
}

#[tokio::test]
async fn a_truncated_tool_call_retries_in_run_with_chunking_guidance_and_recovers() {
    let model = FakeModel::with(vec![
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage {
                uncached_input: 100,
                output: 80,
                ..Usage::default()
            }),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
        Ok(ModelReply {
            content: Some("split and finished".to_owned()),
            reasoning: None,
            tool_calls: Vec::new(),
            usage: Usage {
                uncached_input: 120,
                output: 20,
                ..Usage::default()
            },
            continuation: None,

            web_activities: Vec::new(),
        }),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("build slides")], 100),
        )
        .await,
    );

    assert!(succeeded, "in-run recovery succeeded after truncation");
    assert_eq!(text, "split and finished");
    assert_eq!(usage.uncached_input, 220);
    assert_eq!(usage.output, 100);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let retry_hint = requests[1]
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .unwrap_or_default();
    assert!(
        retry_hint.contains("write_file(..., append: true)"),
        "the recovery prompt guides chunked writing: {retry_hint}"
    );
}

#[tokio::test]
async fn two_consecutive_truncated_tool_calls_replace_the_hint_without_stacking_user_turns() {
    let truncated = || {
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: None,
            partial_reasoning: None,
        })
    };
    let model = FakeModel::with(vec![
        truncated(),
        truncated(),
        Ok(ModelReply {
            content: Some("done on third try".to_owned()),
            reasoning: None,
            tool_calls: Vec::new(),
            usage: Usage::default(),
            continuation: None,

            web_activities: Vec::new(),
        }),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("build slides")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "done on third try");
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        for (index, request) in requests.iter().enumerate() {
            for pair in request.messages.windows(2) {
                assert!(
                    !(pair[0].role == Role::User && pair[1].role == Role::User),
                    "request {index} must not contain consecutive User turns: {:?}",
                    request.messages
                );
            }
        }
        let third_hint = requests[2]
            .messages
            .last()
            .and_then(|message| message.content.as_deref())
            .unwrap_or_default();
        assert_eq!(
            third_hint.matches("single-response output limit").count(),
            1,
            "a second retry replaces its recovery hint instead of duplicating it: {third_hint}"
        );
    }

    // Without write_file in the tool table, the hint does not advertise it.
    let toolless_model = FakeModel::with(vec![truncated(), reply("short answer")]);
    let mut toolless_recorder = TestRecorder::default();
    let (toolless_text, _, toolless_ok) = reply_outcome(
        run(
            &runtime,
            &toolless_model,
            &mut toolless_recorder,
            RunRequest::new("system", vec![Message::user("summarize")], 100).with_tools(Vec::new()),
        )
        .await,
    );
    assert!(toolless_ok);
    assert_eq!(toolless_text, "short answer");
    let toolless_requests = toolless_model.requests.lock().unwrap();
    let toolless_hint = toolless_requests[1]
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .unwrap_or_default();
    assert!(
        !toolless_hint.contains("write_file"),
        "a tool-less request should not suggest write_file: {toolless_hint}"
    );
}

/// A failure or timeout result a scripted shell action returns.
fn shell_result(status: ActionStatus) -> ActionResult {
    let message = match status {
        ActionStatus::TimedOut => "the command timed out",
        _ => "the command failed",
    };
    ActionResult {
        status,
        output: ToolOutput::full(message),
        error: Some(message.to_owned()),
        usage: Box::new(Usage::default()),
    }
}

/// A shell reply that calls one command.
fn shell_call(command: &str) -> Result<ModelReply, ModelFailure> {
    call_reply("shell", json!({"command": command}))
}

/// Whether a request carries the repeated-failure convergence hint.
fn has_failure_hint(request: &ModelRequest) -> bool {
    request.messages.iter().any(|message| {
        message.content.as_deref().is_some_and(|content| {
            content.contains("has failed 3 times in a row")
                || content.contains("has timed out 3 times in a row")
        })
    })
}

/// The repeated-failure hint a request carries, when it carries one.
fn failure_hint(request: &ModelRequest) -> Option<String> {
    request.messages.iter().find_map(|message| {
        message
            .content
            .as_deref()
            .filter(|content| {
                content.contains("has failed 3 times in a row")
                    || content.contains("has timed out 3 times in a row")
            })
            .map(str::to_owned)
    })
}

/// Asserts that no two neighboring Messages share the `User` role.
fn assert_alternating_user_turns(request: &ModelRequest) {
    for pair in request.messages.windows(2) {
        assert!(
            !(pair[0].role == Role::User && pair[1].role == Role::User),
            "a request must not contain consecutive User turns: {:?}",
            request.messages
        );
    }
}

/// Whether a request carries the repeated-success convergence hint.
fn has_repeat_hint(request: &ModelRequest) -> bool {
    request.messages.iter().any(|message| {
        message.content.as_deref().is_some_and(|content| {
            content.contains("returned the exact same result 3 times in a row")
        })
    })
}

/// Whether a request carries the repeated-success breaker hint.
fn has_repeat_breaker_hint(request: &ModelRequest) -> bool {
    request.messages.iter().any(|message| {
        message.content.as_deref().is_some_and(|content| {
            content.contains("returned the exact same result 6 times in a row")
        })
    })
}

/// A successful result that carries one fixed answer.
fn succeeded_with(text: &str) -> ActionResult {
    ActionResult::succeeded(ToolOutput::full(text))
}

/// Scripts `count` successful `shell` calls that all print the same output.
///
/// `read_file` is served by the Space, so a repeated one exercises the repeat
/// guard through the record path; `shell` reaches the Computer, so the same
/// shape exercises the dispatch path. Both must be caught.
fn repeated_shell_successes(count: usize, output: &str) -> (FakeModel, FakeRuntime) {
    let mut replies: Vec<Result<ModelReply, ModelFailure>> =
        (0..count).map(|_| shell_call("cat notes.md")).collect();
    replies.push(reply("done"));
    let model = FakeModel::with(replies);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from(
            (0..count)
                .map(|_| succeeded_with(output))
                .collect::<Vec<_>>(),
        )),
        ..FakeRuntime::default()
    };
    (model, runtime)
}

#[tokio::test]
async fn three_identical_successes_remind_the_model_that_nothing_changed() {
    let (model, runtime) = repeated_shell_successes(4, "the same notes");
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(
        succeeded,
        "three identical successes are a reminder, not a stop"
    );
    let requests = model.requests.lock().unwrap();
    // The fourth request is the first one written after the third identical
    // result, so it is the one that carries the reminder.
    assert_eq!(requests.len(), 5);
    assert!(
        !has_repeat_hint(&requests[2]),
        "two identical results are not yet a loop"
    );
    assert!(
        has_repeat_hint(&requests[3]),
        "the third identical result earns one reminder"
    );
    assert!(
        !has_repeat_hint(&requests[4]),
        "the reminder rides one request only"
    );
    // The guardrail sentence is the promise the reminder makes: a repetition
    // is not proof the task failed, and it is not a lasting lesson.
    let hint = requests[3]
        .messages
        .iter()
        .filter_map(|message| message.content.as_deref())
        .find(|content| content.contains("returned the exact same result"))
        .expect("the reminder text");
    assert!(
        hint.contains("Repetition alone does not establish"),
        "the reminder carries both guardrails: {hint}"
    );
    assert!(
        hint.contains("do not save it to Memory or Skills"),
        "the reminder is not a lasting rule: {hint}"
    );
    assert_alternating_user_turns(&requests[3]);
}

#[tokio::test]
async fn six_identical_successes_trip_the_same_breaker_as_repeated_failures() {
    let (model, runtime) = repeated_shell_successes(7, "the same notes");
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(tools::specs()),
        )
        .await,
    );

    assert!(
        !succeeded,
        "an idle loop ends the Run without claiming success"
    );
    assert!(
        text.contains("kept returning the same result") && text.contains("cat notes.md"),
        "the Run tells the User which call it stopped repeating: {text}"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert!(
        !requests[5].disable_tools,
        "tools stay enabled before the sixth identical result"
    );
    assert!(
        requests[6].disable_tools,
        "the sixth identical result disables tools for one wrap-up reply"
    );
    assert!(
        has_repeat_breaker_hint(&requests[6]),
        "the wrap-up turn is told why its tools are gone"
    );
    // Six calls ran; the seventh reply never reached the Computer because the
    // wrap-up turn ran with tools disabled.
    assert_eq!(recorder.finished.len(), 6);
}

#[tokio::test]
async fn a_call_after_the_repeat_breaker_trips_does_not_move_the_stop() {
    // The sixth identical result trips the breaker; the same reply also asks
    // for a different call. That later call must not overwrite the key the stop
    // reply names or drop the wrap-up hint, so the Run still explains the
    // repetition it stopped on rather than blaming the innocent call.
    let mut replies: Vec<Result<ModelReply, ModelFailure>> =
        (0..5).map(|_| shell_call("cat notes.md")).collect();
    replies.push(calls_reply(vec![
        call("call-a", "shell", json!({"command": "cat notes.md"})),
        call("call-b", "shell", json!({"command": "ls -la"})),
    ]));
    // The wrap-up turn runs with tools disabled, yet this Model still emits a
    // call: the loop skips it and ends the Run with the breaker's own reply.
    replies.push(shell_call("cat notes.md"));
    let model = FakeModel::with(replies);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from(
            (0..7)
                .map(|_| succeeded_with("the same notes"))
                .collect::<Vec<_>>(),
        )),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(tools::specs()),
        )
        .await,
    );

    assert!(
        !succeeded,
        "the breaker ends the Run without claiming success"
    );
    assert!(
        text.contains("kept returning the same result") && text.contains("cat notes.md"),
        "the stop names the call that repeated, not the one that followed: {text}"
    );
    assert!(
        !text.contains("ls -la"),
        "a call that ran once is never blamed for the stop: {text}"
    );
    let requests = model.requests.lock().unwrap();
    let last = requests.last().expect("the Run sent at least one request");
    assert!(
        last.disable_tools,
        "the wrap-up turn runs with tools disabled"
    );
    assert!(
        has_repeat_breaker_hint(last),
        "the wrap-up turn still carries the breaker hint after the later call"
    );
}

#[tokio::test]
async fn a_result_that_changes_resets_the_repeat_streak() {
    // A poll that returns new text each time is progress: the Model is watching
    // something change, and the guard must not call that idle spinning.
    let run_script = |outputs: [&str; 4]| {
        let mut replies: Vec<Result<ModelReply, ModelFailure>> =
            (0..4).map(|_| shell_call("tail -1 job.log")).collect();
        replies.push(reply("done"));
        let model = FakeModel::with(replies);
        let runtime = FakeRuntime {
            shell_results: Mutex::new(VecDeque::from(
                outputs
                    .iter()
                    .map(|output| succeeded_with(output))
                    .collect::<Vec<_>>(),
            )),
            ..FakeRuntime::default()
        };
        (model, runtime)
    };

    for outputs in [
        ["step 1", "step 2", "step 3", "step 4"],
        ["step 1", "step 1", "step 2", "step 2"],
    ] {
        let (model, runtime) = run_script(outputs);
        let mut recorder = TestRecorder::default();
        let (text, _, succeeded) = reply_outcome(
            run(
                &runtime,
                &model,
                &mut recorder,
                RunRequest::new("system", Vec::new(), 100),
            )
            .await,
        );
        assert_eq!(text, "done", "{outputs:?}");
        assert!(succeeded, "{outputs:?}");
        assert!(
            model
                .requests
                .lock()
                .unwrap()
                .iter()
                .all(|request| !has_repeat_hint(request)),
            "a result that changes is progress, not a loop: {outputs:?}"
        );
    }
}

#[tokio::test]
async fn a_different_argument_starts_a_new_repeat_streak() {
    let model = FakeModel::with(vec![
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("read_file", json!({"path": "other.md"})),
        reply("done"),
    ]);
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_repeat_hint(request)),
        "reading a different file breaks the streak"
    );
}

#[tokio::test]
async fn identical_successes_in_one_step_count_once() {
    // A reply that batches three identical calls is one Model decision. Counting
    // each would let a single step trip the breaker on its own.
    let model = FakeModel::with(vec![
        calls_reply(vec![
            call("call-1", "shell", json!({"command": "cat notes.md"})),
            call("call-2", "shell", json!({"command": "cat notes.md"})),
            call("call-3", "shell", json!({"command": "cat notes.md"})),
        ]),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            succeeded_with("the same notes"),
            succeeded_with("the same notes"),
            succeeded_with("the same notes"),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded, "one batched step must not trip the guard");
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_repeat_hint(request)),
        "three calls of one reply count once"
    );
}

#[tokio::test]
async fn a_plan_between_identical_reads_does_not_hide_the_repetition() {
    // A plan write is the Model recording its own intent. It changes nothing
    // the Model reads, so it must neither count as progress nor break the
    // streak the identical reads would otherwise build.
    let model = FakeModel::with(vec![
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("plan", json!({"entries": []})),
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("plan", json!({"entries": []})),
        call_reply("read_file", json!({"path": "notes.md"})),
        reply("done"),
    ]);
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert!(
        requests.iter().any(has_repeat_hint),
        "a plan write is transparent: the third identical read still earns the reminder"
    );
}

#[tokio::test]
async fn a_successful_question_clears_the_repeat_streak() {
    // A Question answers with the acting User's own words, so whatever the Run
    // was repeating before it is no longer the state the Model is in.
    let model = FakeModel::with(vec![
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("ask_user", json!({"text": "which file?"})),
        call_reply("read_file", json!({"path": "notes.md"})),
        reply("done"),
    ]);
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_repeat_hint(request)),
        "the answered Question cleared the two identical reads before it"
    );
}

/// A finished Subagent delivery the parent Run reads.
fn delivery(run: Id) -> Delivery {
    Delivery {
        run,
        text: "a Subagent finished and delivered its result".to_owned(),
    }
}

/// A reply that chose silence by writing only the sentinel.
fn silent_reply() -> Result<ModelReply, ModelFailure> {
    Ok(ModelReply {
        content: Some(crate::silent::NO_REPLY.to_owned()),
        reasoning: None,
        tool_calls: Vec::new(),
        usage: Usage {
            output: 1,
            ..Usage::default()
        },
        continuation: None,
        web_activities: Vec::new(),
    })
}

#[tokio::test]
async fn a_silent_reply_after_a_delivery_is_nudged_once_and_answered() {
    // The shape this guards: a 1:1 Chat Run wakes to read a finished Subagent,
    // then answers `NO_REPLY`. The User is waiting for that result, so the loop
    // asks once more with the Space's sentence and the Model answers.
    let delivered = Id::new();
    let model = FakeModel::with(vec![silent_reply(), reply("the report is ready")]);
    let mut recorder = TestRecorder {
        deliveries: VecDeque::from([vec![delivery(delivered)], Vec::new()]),
        silent_nudge: Some("Answer the User with the Subagent's outcome.".to_owned()),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_allow_silent(true),
        )
        .await,
    );

    assert_eq!(text, "the report is ready");
    assert!(succeeded);
    assert_eq!(
        recorder.silent_nudge_calls, 1,
        "the loop asks once, not on every silent reply"
    );
    assert_eq!(
        recorder.nudged_deliveries,
        vec![vec![delivered]],
        "the nudge is asked about the deliveries this request already read"
    );
    // The silent reply is not recorded, but the retry is, and the retry carries
    // the sentence beside the same delivery.
    assert_eq!(
        recorder.replies.len(),
        1,
        "only the answering reply reaches the record"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let retry = requests[1]
        .messages
        .iter()
        .filter_map(|message| message.content.as_deref())
        .find(|content| content.contains("Answer the User with the Subagent's outcome."));
    assert!(
        retry.is_some(),
        "the retry carries the nudge as a User turn"
    );
    // The nudge merges into the delivery's own User turn rather than adding a
    // second one, so a strict role-alternation Provider still accepts the retry.
    let rendered: Vec<&str> = requests[1]
        .messages
        .iter()
        .filter_map(|message| message.content.as_deref())
        .collect();
    assert!(
        rendered.iter().any(|content| {
            content.contains("a Subagent finished and delivered its result")
                && content.contains("Answer the User with the Subagent's outcome.")
        }),
        "the retry still reads the delivery, merged with the nudge: {rendered:?}"
    );
    assert_eq!(
        rendered
            .iter()
            .filter(|content| content.contains("Answer the User with the Subagent's outcome."))
            .count(),
        1,
        "the nudge rides exactly one Message"
    );
    assert_alternating_user_turns(&requests[1]);
}

#[tokio::test]
async fn a_model_that_stays_silent_after_the_nudge_is_taken_at_its_word() {
    // One reminder, then the Model's own answer stands: it was told the result
    // had to be delivered and still chose silence.
    let delivered = Id::new();
    let model = FakeModel::with(vec![silent_reply(), silent_reply()]);
    let mut recorder = TestRecorder {
        deliveries: VecDeque::from([vec![delivery(delivered)], Vec::new()]),
        silent_nudge: Some("Answer the User with the Subagent's outcome.".to_owned()),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_allow_silent(true),
        )
        .await,
    );

    assert_eq!(
        recorder.silent_nudge_calls, 1,
        "a second silent reply is not nudged again"
    );
    assert_eq!(
        text,
        crate::silent::NO_REPLY,
        "the Run ends with the sentinel the Model wrote"
    );
    assert!(
        succeeded,
        "a Run admitted for silence still succeeds silently"
    );
    assert_eq!(
        model.requests.lock().unwrap().len(),
        2,
        "the Run stops after the single retry"
    );
}

#[tokio::test]
async fn a_run_that_may_not_end_silently_nudges_once_and_never_leaks_sentinel() {
    // When a Run must answer (`allow_silent == false`) and the Model mistakenly
    // writes only `NO_REPLY`, the loop nudges once with its built-in non-silent
    // hint (without calling the delivery-only `silent_reply_nudge` hook) and
    // returns the Model's real answer on retry.
    let model = FakeModel::with(vec![silent_reply(), reply("Here is the status update.")]);
    let mut recorder = TestRecorder {
        silent_nudge: Some("Delivery-only nudge should not be asked.".to_owned()),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "Here is the status update.");
    assert!(succeeded);
    assert_eq!(
        recorder.silent_nudge_calls, 0,
        "a non-silent Run uses the built-in sentinel nudge, not the delivery hook"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 2);

    // If the Model still writes only `NO_REPLY` after the single nudge, the Run
    // fails cleanly as an empty reply instead of posting literal `NO_REPLY`.
    let stubborn = FakeModel::with(vec![silent_reply(), silent_reply()]);
    let mut stubborn_recorder = TestRecorder::default();
    let outcome = run(
        &FakeRuntime::default(),
        &stubborn,
        &mut stubborn_recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await
    .unwrap();
    match outcome {
        RunOutcome::Reply {
            text,
            succeeded,
            error_code,
            ..
        } => {
            assert!(!succeeded);
            assert_eq!(error_code, Some(crate::model::RunFailureCode::EmptyReply));
            assert_ne!(text, crate::silent::NO_REPLY);
        }
        other => panic!("expected empty-reply failure, got {other:?}"),
    }
    assert_eq!(stubborn.requests.lock().unwrap().len(), 2);

    // When a newer User steer is already waiting, a pre-steer `NO_REPLY` skips
    // the nudge so the next step can read that steer instead of retrying stale
    // context.
    let steered_model = FakeModel::with(vec![silent_reply()]);
    let mut steered_recorder = TestRecorder {
        disallow_silent: true,
        unread_steers: true,
        ..TestRecorder::default()
    };
    let steered = run(
        &FakeRuntime::default(),
        &steered_model,
        &mut steered_recorder,
        RunRequest::new("system", Vec::new(), 100).with_allow_silent(true),
    )
    .await
    .unwrap();
    assert!(matches!(
        steered,
        RunOutcome::Reply {
            succeeded: false,
            error_code: Some(crate::model::RunFailureCode::EmptyReply),
            ..
        }
    ));
    assert_eq!(steered_model.requests.lock().unwrap().len(), 1);
    assert_eq!(*steered_model.stream_resets.lock().unwrap(), 0);

    // Silent-allowed run with unread steer + `NO_REPLY` skips delivery nudge
    // (consistent with empty replies).
    let silent_steered_model = FakeModel::with(vec![silent_reply()]);
    let mut silent_steered_recorder = TestRecorder {
        silent_nudge: Some("Answer the User with the Subagent's outcome.".to_owned()),
        unread_steers: true,
        ..TestRecorder::default()
    };
    let (silent_steered_text, _, silent_steered_ok) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &silent_steered_model,
            &mut silent_steered_recorder,
            RunRequest::new("system", Vec::new(), 100).with_allow_silent(true),
        )
        .await,
    );
    assert!(silent_steered_ok);
    assert_eq!(silent_steered_text, crate::silent::NO_REPLY);
    assert_eq!(silent_steered_recorder.silent_nudge_calls, 0);
    assert_eq!(silent_steered_model.requests.lock().unwrap().len(), 1);
    assert_eq!(*silent_steered_model.stream_resets.lock().unwrap(), 0);

    // Silent-nudge retry notifies `model.reset_text_stream()` so live voice TTS
    // discards any buffered `NO_REPLY` before streaming the retried answer.
    let reset_model = FakeModel::with(vec![silent_reply(), reply("Done.")]);
    let mut reset_recorder = TestRecorder {
        disallow_silent: true,
        ..TestRecorder::default()
    };
    let (reset_text, _, reset_ok) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &reset_model,
            &mut reset_recorder,
            RunRequest::new("system", Vec::new(), 100).with_allow_silent(false),
        )
        .await,
    );
    assert!(reset_ok);
    assert_eq!(reset_text, "Done.");
    assert_eq!(*reset_model.stream_resets.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_silent_reply_nudge_fires_at_most_once_across_steps() {
    // If the Model responds to a silent-reply nudge by calling a tool and then
    // still writes `NO_REPLY` on the next step, the Run must take it at its
    // word instead of nudging forever on every later step.
    let delivered = Id::new();
    let model = FakeModel::with(vec![
        silent_reply(),
        call_reply("read_file", json!({"path": "notes.md"})),
        silent_reply(),
    ]);
    let mut recorder = TestRecorder {
        deliveries: VecDeque::from([vec![delivery(delivered)], Vec::new()]),
        silent_nudge: Some("Answer the User with the Subagent's outcome.".to_owned()),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_allow_silent(true)
                .with_allow_empty(true),
        )
        .await,
    );

    assert_eq!(text, crate::silent::NO_REPLY);
    assert!(succeeded);
    assert_eq!(
        recorder.silent_nudge_calls, 1,
        "the nudge budget is per-Run, not reset on every step"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[0].allow_empty, "initial request keeps allow_empty");
    assert!(
        !requests[1].allow_empty,
        "the active silent-nudge retry requires a non-empty answer"
    );
    assert!(
        requests[2].allow_empty,
        "a later step restores allow_empty even though the per-Run nudge budget is spent"
    );
}

#[tokio::test]
async fn an_intervening_failure_resets_the_repeat_streak() {
    // Two identical successes, a failing call, and another identical success
    // are not three consecutive identical successes.
    let model = FakeModel::with(vec![
        shell_call("cat notes.md"),
        shell_call("cat notes.md"),
        shell_call("make test"),
        shell_call("cat notes.md"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            succeeded_with("the same notes"),
            succeeded_with("the same notes"),
            shell_result(ActionStatus::Failed),
            succeeded_with("the same notes"),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_repeat_hint(request)),
        "a failing call between identical successes resets the repeat streak"
    );
}

#[tokio::test]
async fn a_new_repeat_streak_after_changing_work_warns_again() {
    // Switching to a different target resets `hinted` alongside the count
    // (matching `FailureStreak`), so a second stuck streak in the same Run
    // still gets its convergence warning at 3 rather than jumping silently to
    // the breaker.
    let model = FakeModel::with(vec![
        call_reply("read_file", json!({"path": "a.md"})),
        call_reply("read_file", json!({"path": "a.md"})),
        call_reply("read_file", json!({"path": "a.md"})),
        call_reply("read_file", json!({"path": "b.md"})),
        call_reply("read_file", json!({"path": "b.md"})),
        call_reply("read_file", json!({"path": "b.md"})),
        reply("done"),
    ]);
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert!(
        has_repeat_hint(&requests[3]),
        "first streak warns after three identical reads of a.md"
    );
    assert!(
        has_repeat_hint(&requests[6]),
        "second streak warns again after three identical reads of b.md"
    );
}

#[tokio::test]
async fn live_mcp_calls_preserve_summary_argument_and_do_not_match_builtin_names() {
    // On live steps `recorded.server` is None until approval; an MCP server
    // owns its `summary` field (e.g. Jira/Calendar titles), so three live MCP
    // calls with different `summary` values are distinct calls, not a repeat
    // streak.
    let mcp_tool = ToolSpec {
        name: "mcp__jira__create_issue".to_owned(),
        description: "Create an issue.".to_owned(),
        parameters: json!({"type": "object"}),
    };
    let model = FakeModel::with(vec![
        call_reply(
            "mcp__jira__create_issue",
            json!({"project": "ENG", "summary": "Fix login"}),
        ),
        call_reply(
            "mcp__jira__create_issue",
            json!({"project": "ENG", "summary": "Fix logout"}),
        ),
        call_reply(
            "mcp__jira__create_issue",
            json!({"project": "ENG", "summary": "Fix billing"}),
        ),
        reply("done"),
    ]);
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(vec![mcp_tool]),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_repeat_hint(request)),
        "MCP-owned `summary` arguments stay part of the call identity"
    );
    assert!(
        !super::repeats_transparently(neha::tool::PLAN, true),
        "MCP tools never match built-in transparent record tool names"
    );
    assert!(
        !super::resets_repeat_on_success(neha::tool::ASK_USER, true),
        "MCP tools never match built-in reset tool names"
    );
}

#[tokio::test]
async fn a_steer_clears_the_failure_streak_and_its_queued_reminder() {
    // A Steer replaces what the Run was doing, so a queued failure convergence
    // hint from the prior direction must not ride along with the steered
    // request.
    let steer = Steer {
        message: Id::new(),
        text: "skip the build and run fmt instead".to_owned(),
        pictures: Vec::new(),
    };
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder {
        steers: VecDeque::from([Vec::new(), Vec::new(), Vec::new(), vec![steer]]),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_failure_hint(request)),
        "the Steer cleared the failure streak before its queued hint could be sent"
    );
}

#[tokio::test]
async fn a_call_after_the_failure_breaker_trips_in_the_same_step_does_not_disarm_it() {
    // The sixth consecutive failure of `npm run build` trips the failure
    // breaker; a second batched call in the same step (even one that succeeds)
    // must not wipe `tripped`, `signature`, or the wrap-up hint.
    let mut replies: Vec<Result<ModelReply, ModelFailure>> =
        (0..5).map(|_| shell_call("npm run build")).collect();
    replies.push(calls_reply(vec![
        call("call-a", "shell", json!({"command": "npm run build"})),
        call("call-b", "shell", json!({"command": "echo ok"})),
    ]));
    replies.push(reply("cannot complete the build"));
    let model = FakeModel::with(replies);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            succeeded_with("ok"),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(tools::specs()),
        )
        .await,
    );

    assert_eq!(text, "cannot complete the build");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    let last = requests.last().expect("the wrap-up request");
    assert!(
        last.disable_tools,
        "a later call in the same step must not disarm the tripped failure breaker"
    );
    assert!(
        last.messages.iter().any(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("has failed 6 times in a row"))
        }),
        "the wrap-up turn still carries the failure breaker hint"
    );
}

#[tokio::test]
async fn a_steer_clears_the_repeat_streak_and_its_queued_reminder() {
    // A Steer replaces what the Run was doing, so a reminder about the work it
    // replaced must not ride along with the request the Steer joins.
    let steer = Steer {
        message: Id::new(),
        text: "stop reading that file".to_owned(),
        pictures: Vec::new(),
    };
    // The Steer lands on the fourth request, after the third identical read has
    // already queued a reminder. A Steer that arrived before any hint existed
    // would pass this test without ever exercising what its name promises.
    let model = FakeModel::with(vec![
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("read_file", json!({"path": "notes.md"})),
        call_reply("read_file", json!({"path": "notes.md"})),
        reply("done"),
    ]);
    let mut recorder = TestRecorder {
        steers: VecDeque::from([Vec::new(), Vec::new(), Vec::new(), vec![steer]]),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        model
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_repeat_hint(request)),
        "the Steer cleared the streak before the reminder could be read"
    );
}

#[tokio::test]
async fn three_consecutive_failures_of_one_command_add_one_convergence_hint() {
    let model = FakeModel::with(vec![
        shell_call("  npm   run build "),
        shell_call("npm run build"),
        shell_call("npm\nrun\tbuild"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("build the slides")], 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    for (index, request) in requests.iter().take(3).enumerate() {
        assert!(
            !has_failure_hint(request),
            "request {index} precedes the third consecutive failure"
        );
        assert_alternating_user_turns(request);
    }
    let hint = failure_hint(&requests[3]).expect("the fourth request carries the hint");
    assert!(
        hint.contains("has failed 3 times in a row"),
        "the hint names the failure and its count: {hint}"
    );
    assert!(
        hint.contains("`npm run build`"),
        "the hint names the normalized command: {hint}"
    );
    assert!(
        !hint.contains("timed out"),
        "a failed call is not reported as a timeout: {hint}"
    );
    assert!(
        requests[3]
            .messages
            .last()
            .is_some_and(|message| message.role == Role::User),
        "the hint rides the request's last User turn"
    );
    assert_alternating_user_turns(&requests[3]);
    assert!(
        !has_failure_hint(&requests[4]),
        "a streak hints once and the hint never enters the history"
    );
    assert!(
        recorder.replies.iter().all(|(_, content, calls, _)| {
            content
                .as_deref()
                .is_none_or(|text| !text.contains("3 times in a row"))
                && calls
                    .iter()
                    .all(|call| !call.arguments.to_string().contains("3 times in a row"))
        }),
        "the hint never enters the record: {:?}",
        recorder.replies
    );
    assert_eq!(recorder.finished.len(), 4);
    assert!(
        recorder
            .finished
            .iter()
            .all(|(_, status)| *status == ActionStatus::Failed)
    );
}

#[tokio::test]
async fn a_timed_out_command_gets_its_own_hint_merged_into_a_trailing_user_turn() {
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::TimedOut),
            shell_result(ActionStatus::TimedOut),
            shell_result(ActionStatus::TimedOut),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder {
        // The fourth request also reads a one-shot note: the hint merges into
        // that trailing User turn instead of adding a second one.
        one_shot_notes: VecDeque::from([
            None,
            None,
            None,
            Some("the resumed step reads this".to_owned()),
        ]),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("build the slides")], 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    for (index, request) in requests.iter().take(3).enumerate() {
        assert!(
            !has_failure_hint(request),
            "request {index} precedes the third consecutive timeout"
        );
    }
    let request = &requests[3];
    assert_alternating_user_turns(request);
    let last = request.messages.last().expect("the request has messages");
    assert_eq!(last.role, Role::User);
    let content = last.content.as_deref().expect("the merged note has text");
    assert!(content.contains("the resumed step reads this"), "{content}");
    assert!(
        content.contains("has timed out 3 times in a row"),
        "a timeout is reported as a timeout: {content}"
    );
    assert!(
        !content.contains("has failed 3 times in a row"),
        "the timeout hint does not claim a failure: {content}"
    );
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|text| text.contains("has timed out 3 times in a row"))
            })
            .count(),
        1,
        "the hint rides exactly one Message"
    );
}

#[tokio::test]
async fn a_success_clears_the_failure_streak_and_a_new_streak_hints_again() {
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            ActionResult::succeeded(ToolOutput::full("ok")),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 8);
    assert!(failure_hint(&requests[3]).is_some());
    for index in [4, 5, 6] {
        assert!(
            !has_failure_hint(&requests[index]),
            "the success cleared the streak before request {index}"
        );
    }
    assert!(
        failure_hint(&requests[7]).is_some(),
        "a fresh streak after the success hints again"
    );
}

#[tokio::test]
async fn a_changed_command_or_failure_kind_resets_the_failure_streak() {
    let changed_command = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm test"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &changed_command,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        changed_command
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_failure_hint(request)),
        "a different command breaks the streak"
    );

    let changed_kind = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::TimedOut),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &changed_kind,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        changed_kind
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_failure_hint(request)),
        "a different failure kind breaks the streak"
    );
}

#[tokio::test]
async fn three_failing_calls_in_one_step_update_the_streak_in_order() {
    let model = FakeModel::with(vec![
        calls_reply(vec![
            call("call-1", "shell", json!({"command": "npm run build"})),
            call("call-2", "shell", json!({"command": "npm run build"})),
            call("call-3", "shell", json!({"command": "npm run build"})),
        ]),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(!has_failure_hint(&requests[0]));
        assert!(
            failure_hint(&requests[1]).is_some_and(|hint| hint.contains("`npm run build`")),
            "the next request reads the hint after the step's third failure"
        );
    }

    // A success later in the same step clears the undelivered hint.
    let model = FakeModel::with(vec![
        calls_reply(vec![
            call("call-1", "shell", json!({"command": "npm run build"})),
            call("call-2", "shell", json!({"command": "npm run build"})),
            call("call-3", "shell", json!({"command": "npm run build"})),
            call("call-4", "shell", json!({"command": "npm run build"})),
        ]),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            ActionResult::succeeded(ToolOutput::full("ok")),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        !has_failure_hint(&requests[1]),
        "the step's success clears the hint the third failure queued"
    );
}

#[tokio::test]
async fn six_consecutive_failures_trip_the_breaker_for_one_tool_free_wrap_up() {
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        reply("Build keeps failing with the same error; stopping here."),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let request = RunRequest::new("system", vec![Message::user("build it")], 100)
        .with_tools(tools::specs())
        .with_native_web_search(Some(crate::model::NativeWebSearchSpec {
            enable_search: true,
            enable_fetch: false,
            max_uses: 2,
        }));

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(
        text,
        "Build keeps failing with the same error; stopping here."
    );
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert!(
        failure_hint(&requests[3]).is_some(),
        "third failure still delivers the convergence hint"
    );
    assert!(
        !requests[5].disable_tools && !requests[5].tools.is_empty(),
        "tools stay enabled before the sixth failure"
    );
    let wrap_up = &requests[6];
    assert!(
        wrap_up.disable_tools,
        "the sixth consecutive failure sets disable_tools for the final wrap-up turn"
    );
    assert!(
        !wrap_up.tools.is_empty(),
        "tool declarations stay attached so strict Providers accept prior tool rounds and keep the prompt cache prefix"
    );
    assert!(
        wrap_up.native_web_search.is_none(),
        "native web search is disabled on the tool-free wrap-up turn"
    );
    let breaker_hint = wrap_up
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .expect("wrap-up turn carries the circuit-breaker hint");
    assert!(
        breaker_hint.contains("has failed 6 times in a row")
            && breaker_hint.contains("Tool calls are disabled"),
        "{breaker_hint}"
    );
    assert_alternating_user_turns(wrap_up);
    assert_eq!(recorder.finished.len(), 6);
}

#[tokio::test]
async fn a_stubborn_model_after_the_breaker_trips_stops_without_running_tools() {
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        // Model ignores tools: [] and tries to call shell a 7th time.
        shell_call("npm run build"),
        reply("unreachable"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("build it")], 100)
                .with_tools(tools::specs()),
        )
        .await,
    );

    assert!(!succeeded);
    assert!(
        text.contains("failed 6 times in a row") && text.contains("`npm run build`"),
        "{text}"
    );
    assert_eq!(
        model.requests.lock().unwrap().len(),
        7,
        "the loop stops right after the tool-free wrap-up turn"
    );
    assert_eq!(
        recorder.finished.len(),
        6,
        "no seventh action runs after the breaker trips"
    );
    let last_step_skips = &recorder.skipped.last().expect("wrap-up step recorded").1;
    assert_eq!(last_step_skips.len(), 1);
    assert_eq!(last_step_skips[0].text, super::BREAKER_BATCH_REFUSAL);
}

#[tokio::test]
async fn a_batched_seventh_identical_failure_in_one_step_is_refused_without_running() {
    let model = FakeModel::with(vec![
        calls_reply(
            (1..=7)
                .map(|i| {
                    call(
                        &format!("call-{i}"),
                        "shell",
                        json!({"command": "npm run build"}),
                    )
                })
                .collect(),
        ),
        reply("stopped cleanly"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            // Would succeed if wrongly dispatched — must never be popped.
            ActionResult::succeeded(ToolOutput::full("should not run")),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(tools::specs()),
        )
        .await,
    );

    assert_eq!(text, "stopped cleanly");
    assert!(succeeded);
    assert_eq!(
        runtime.shell_results.lock().unwrap().len(),
        1,
        "the seventh batched call never reached the runtime"
    );
    assert_eq!(
        recorder.finished.len(),
        6,
        "the skipped seventh call is recorded as skipped, never as a started/finished action"
    );
    let step_skips = &recorder.skipped[0].1;
    assert_eq!(step_skips.len(), 1);
    assert_eq!(step_skips[0].text, super::BREAKER_BATCH_REFUSAL);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].disable_tools && !requests[1].tools.is_empty());
}

#[tokio::test]
async fn a_failure_hint_survives_a_truncation_retry() {
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        Err(ModelFailure {
            code: neha::error::ErrorCode::InvalidArgument,
            detail: "the Provider cut the reply at its output limit".to_owned(),
            partial_text: None,
            error_code: Some(neha::model::RunFailureCode::Truncated),
            usage: Box::new(Usage::default()),
            context_too_large: false,
            budget_exceeded: false,
            truncated_tool_call: true,
            truncated_tool_name: None,
            partial_reasoning: None,
        }),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("build the slides")], 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(failure_hint(&requests[3]).is_some());
    let retried = &requests[4];
    assert_alternating_user_turns(retried);
    let last = retried.messages.last().expect("the retry has messages");
    assert_eq!(last.role, Role::User);
    let content = last.content.as_deref().expect("the retry hint has text");
    assert!(
        content.contains("has failed 3 times in a row"),
        "the retry keeps the failure hint: {content}"
    );
    assert!(
        content.contains("single-response output limit"),
        "the retry adds the truncation hint: {content}"
    );
    assert_eq!(
        content.matches("has failed 3 times in a row").count(),
        1,
        "the retry keeps one failure hint: {content}"
    );
}

#[tokio::test]
async fn a_failure_hint_survives_an_overflow_compaction_retry() {
    let model = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        too_large(),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
            shell_result(ActionStatus::Failed),
        ])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("build the slides")], 100)
        .with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(failure_hint(&requests[3]).is_some());
    let retried = &requests[4];
    assert_alternating_user_turns(retried);
    let last = retried.messages.last().expect("the retry has messages");
    assert_eq!(last.role, Role::User);
    let content = last.content.as_deref().expect("the retry hint has text");
    assert!(content.contains("summary"), "{content}");
    assert!(
        content.contains("has failed 3 times in a row"),
        "the compacted retry keeps the failure hint: {content}"
    );
    assert_eq!(
        content.matches("has failed 3 times in a row").count(),
        1,
        "the compacted retry keeps one failure hint: {content}"
    );
}

#[tokio::test]
async fn refused_calls_never_count_as_tool_failures() {
    let mut bad_arguments = call_reply("write_file", json!({}));
    if let Ok(reply) = &mut bad_arguments {
        reply.tool_calls[0].arguments = "not json".to_owned();
    }
    let parse_refused = FakeModel::with(vec![
        bad_arguments.clone(),
        bad_arguments.clone(),
        bad_arguments,
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &parse_refused,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.finished.len(), 3);
    assert!(
        recorder
            .finished
            .iter()
            .all(|(_, status)| *status == ActionStatus::Failed)
    );
    assert!(
        parse_refused
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_failure_hint(request)),
        "calls the parser refused are not tool failures"
    );

    let declined = FakeModel::with(vec![
        shell_call("npm run build"),
        shell_call("npm run build"),
        shell_call("npm run build"),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        decisions: VecDeque::from([
            Authorization::Refuse("the User declined".to_owned()),
            Authorization::Refuse("the User declined".to_owned()),
            Authorization::Refuse("the User declined".to_owned()),
        ]),
        ..TestRecorder::default()
    };
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &declined,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        runtime.actions.lock().unwrap().is_empty(),
        "a refused call never reaches the Computer"
    );
    assert!(
        declined
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !has_failure_hint(request)),
        "calls the approval gate refused are not tool failures"
    );
}

#[test]
fn failure_signatures_group_formatted_targets_but_not_tool_or_kind() {
    assert_eq!(
        failure_target(&json!({"command": "  npm   run\tbuild\n--silent  "})),
        Some("npm run build --silent".to_owned())
    );
    assert_eq!(
        failure_target(&json!({"path": " slides/out.pptx "})),
        Some("slides/out.pptx".to_owned())
    );
    assert_eq!(
        failure_target(&json!({"name": "office"})),
        Some("office".to_owned())
    );
    assert_eq!(failure_target(&json!({"command": "   "})), None);
    assert_eq!(failure_target(&json!({"command": 7})), None);
    assert_eq!(failure_target(&Value::String("not json".to_owned())), None);
    assert_eq!(failure_target(&json!({"content": "body"})), None);

    let failed = FailureSignature::of(
        "shell",
        &json!({"command": "npm run build"}),
        ActionStatus::Failed,
    )
    .expect("a failed call has a signature");
    assert_eq!(
        Some(failed.clone()),
        FailureSignature::of(
            "shell",
            &json!({"command": "  npm\nrun   build "}),
            ActionStatus::Failed
        )
    );
    assert_ne!(
        Some(failed.clone()),
        FailureSignature::of(
            "shell",
            &json!({"command": "npm run build"}),
            ActionStatus::TimedOut
        )
    );
    assert_ne!(
        Some(failed),
        FailureSignature::of(
            "process_start",
            &json!({"command": "npm run build"}),
            ActionStatus::Failed
        )
    );
    assert_eq!(
        FailureSignature::of(
            "shell",
            &json!({"command": "true"}),
            ActionStatus::Succeeded
        ),
        None
    );
    assert_eq!(
        FailureSignature::of("shell", &json!({"command": "true"}), ActionStatus::Unknown),
        None
    );
}

#[tokio::test]
async fn a_run_keeps_going_past_eight_tool_steps_until_it_answers() {
    // Each step reads a different directory: the Run has no step cap, and a
    // Run that instead repeated one call would rightly be stopped by the
    // repeated-success guard before reaching the ninth.
    let mut replies: Vec<_> = (0..9)
        .map(|index| call_reply("list_files", json!({"path": format!("dir-{index}")})))
        .collect();
    replies.push(reply("done"));
    let model = FakeModel::with(replies);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "done");
    // Nine tool steps, then the step that carries the answer.
    assert_eq!(recorder.steps.len(), 10);
    assert_eq!(recorder.started.len(), 9);
}

#[tokio::test]
async fn a_recorder_failure_stops_the_loop() {
    let model = FakeModel::with(vec![reply("hello")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        fail_at: Some("step"),
        ..TestRecorder::default()
    };

    let error = run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    )
    .await;

    assert!(matches!(error, Err(LoopError::Record(_))));
}

#[test]
fn a_run_can_be_spawned() {
    fn is_send<T: Send>(_: &T) {}
    let runtime = FakeRuntime::default();
    let model = FakeModel::with(Vec::new());
    let mut recorder = TestRecorder::default();

    is_send(&run(
        &runtime,
        &model,
        &mut recorder,
        RunRequest::new("system", Vec::new(), 100),
    ));
}

#[tokio::test]
async fn a_memory_call_never_asks_and_returns_its_result_to_the_model() {
    let model = FakeModel::with(vec![
        call_reply(
            "remember",
            json!({"kind": "rule", "scope": "owner", "text": "keep notes"}),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.order,
        ["reply", "memory", "step", "reply", "step"],
        "a memory call asks for no approval and starts no action"
    );
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    assert!(recorder.finished.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
    assert_eq!(
        recorder.memories,
        [(
            1,
            MemoryCall::Remember {
                kind: MemoryKind::Rule,
                scope: Some(MemoryScope::Owner),
                text: "keep notes".to_owned(),
                replaces: Vec::new(),
            }
        )]
    );
    // The Model reads the result under the call's own identifier.
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[1]),
        [(
            "call-1".to_owned(),
            "{\"memory\":\"remembered\"}".to_owned()
        )]
    );
}

#[tokio::test]
async fn a_plan_call_never_asks_and_returns_its_answer_to_the_model() {
    let model = FakeModel::with(vec![
        call_reply(
            "plan",
            json!({"entries": [
                {"title": "Read the receipts", "state": "done"},
                {"title": "Buy the pass", "state": "doing"},
            ]}),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.order,
        ["reply", "plan", "step", "reply", "step"],
        "a plan call asks for no approval and starts no action"
    );
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    assert!(recorder.finished.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
    assert_eq!(recorder.plans.len(), 1);
    assert_eq!(recorder.plans[0].0, 1);
    assert_eq!(recorder.plans[0].1.entries.len(), 2);
    // The Model reads the result under the call's own identifier.
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[1]),
        [("call-1".to_owned(), "Plan updated: 1 of 2 done.".to_owned())]
    );
}

#[tokio::test]
async fn a_refused_plan_call_asks_nothing_and_records_no_plan() {
    let model = FakeModel::with(vec![
        call_reply(
            "plan",
            json!({"entries": [{"title": "x", "state": "blocked"}]}),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(recorder.plans.is_empty(), "a refusal records no plan");
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    let requests = model.requests.lock().unwrap();
    let refusal = &tool_messages(&requests[1])[0].1;
    assert!(
        refusal.contains("blocked"),
        "the Model reads the refusal: {refusal}"
    );
}

#[tokio::test]
async fn a_plan_that_clears_the_list_answers_as_cleared() {
    let model = FakeModel::with(vec![
        call_reply("plan", json!({"entries": []})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (_, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(recorder.plans.len(), 1);
    assert!(recorder.plans[0].1.entries.is_empty());
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[1]),
        [("call-1".to_owned(), "Plan cleared.".to_owned())]
    );
}

#[tokio::test]
async fn a_resumed_step_replays_a_memory_answer_before_the_approved_action() {
    // The step asked to remember something, then to run a shell command,
    // and waited on the shell command. The memory call's answer is in the
    // record, so the resumed step replays it instead of running the call
    // again.
    let approved_action = Id::new();
    let calls = vec![
        recorded(
            "call-1",
            "remember",
            json!({"kind": "note", "scope": "owner", "text": "the build uses nix"}),
        ),
        recorded("call-2", "shell", json!({"command": "nix build"})),
    ];
    // The history ends with the memory answer the record keeps.
    let history = vec![
        Message::user("go"),
        Message::tool_result("call-1".to_owned(), "{\"memory\":\"recorded\"}".to_owned()),
    ];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100).with_resume(resume(calls, 1, approved_action)),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        recorder.memories.is_empty(),
        "a replay reads the recorded answer and never runs the memory call again"
    );
    assert_eq!(
        recorder.started,
        [(2, "shell".to_owned(), approved_action)],
        "the approved action keeps its id and is not asked again"
    );
    assert!(recorder.approvals.is_empty());
    // The Model reads the recorded memory answer, then the action's result.
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[0]),
        [
            ("call-1".to_owned(), "{\"memory\":\"recorded\"}".to_owned()),
            ("call-2".to_owned(), "42".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_refused_memory_call_records_its_answer() {
    // Bad arguments make the loop refuse a memory call before it runs; the
    // refusal is still the memory tool's answer, so the record keeps it.
    let model = FakeModel::with(vec![
        calls_reply(vec![call("call-1", "remember", json!({"kind": "note"}))]),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.refusals.len(), 1, "the refusal is recorded");
    assert_eq!(recorder.refusals[0].0, 1);
    assert_eq!(recorder.refusals[0].1, "call-1");
    assert!(recorder.memories.is_empty());
    // The Model reads the recorded answer, and the loop asked nothing and
    // started no action for the refused call.
    let refusal = recorder.refusals[0].2.clone();
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[1]),
        [("call-1".to_owned(), refusal)]
    );
}

#[tokio::test]
async fn a_vault_call_never_asks_and_returns_its_answer_to_the_model() {
    let model = FakeModel::with(vec![
        call_reply("list_credentials", json!({})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.order,
        ["reply", "vault", "step", "reply", "step"],
        "a Vault call asks for no approval and starts no action"
    );
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    assert!(recorder.finished.is_empty());
    assert!(runtime.actions.lock().unwrap().is_empty());
    assert_eq!(
        recorder.vaults,
        [(1, "list_credentials".to_owned(), "call-1".to_owned())]
    );
    // The Model reads the result under the call's own identifier.
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[1]),
        [("call-1".to_owned(), "the Vault answered".to_owned())]
    );
}

#[tokio::test]
async fn a_vault_call_with_bad_arguments_still_reaches_the_recorder() {
    // The loop refused the call before anything ran, but the Space still
    // answers it: a Vault refusal is a tool result the record keeps.
    let model = FakeModel::with(vec![
        calls_reply(vec![call(
            "call-1",
            "request_credential",
            json!({"label": "Deploy key"}),
        )]),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.order,
        ["reply", "vault", "step", "reply", "step"],
        "the recorder answers a refused Vault call"
    );
    assert_eq!(recorder.vaults.len(), 1);
    assert!(
        recorder.replies[0].2[0].refused.is_some(),
        "the loop kept the parse refusal"
    );
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[1]),
        [("call-1".to_owned(), "the Vault answered".to_owned())]
    );
}

#[tokio::test]
async fn a_vault_request_that_waits_ends_the_run_with_a_credential() {
    let arguments = json!({
        "label": "Deploy key",
        "purpose": "Push the release",
        "kind": "secret",
        "name": "site-api-key",
    });
    let model = FakeModel::with(vec![call_reply("request_credential", arguments.clone())]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    recorder.vault_answers.push_back(VaultAnswer::Wait);

    let credential = waiting_credential(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(
        credential,
        WaitingCredential {
            step: 1,
            index: 0,
            call: "call-1".to_owned(),
            tool: "request_credential".to_owned(),
            arguments,
        }
    );
    assert_eq!(recorder.order, ["reply", "vault"]);
    assert!(recorder.approvals.is_empty());
    assert!(recorder.started.is_empty());
    assert!(
        recorder.steps.is_empty(),
        "the step did not complete before the User answers"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_resumed_step_replays_a_vault_answer_before_the_approved_action() {
    // The step listed the Vault, then ran a shell command, and waited on
    // the command. The list's answer is in the record, so the resumed step
    // replays it instead of asking the Space again.
    let approved_action = Id::new();
    let calls = vec![
        recorded("call-1", "list_credentials", json!({})),
        recorded(
            "call-2",
            "shell",
            json!({"command": "printenv SITE_API_KEY"}),
        ),
    ];
    let history = vec![
        Message::user("go"),
        Message::tool_result(
            "call-1".to_owned(),
            "The Vault holds no entry you may use.".to_owned(),
        ),
    ];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100).with_resume(resume(calls, 1, approved_action)),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        recorder.vaults.is_empty(),
        "a replay reads the recorded answer and never asks the Vault again"
    );
    assert_eq!(
        recorder.started,
        [(2, "shell".to_owned(), approved_action)],
        "the approved action keeps its id and is not asked again"
    );
    assert!(recorder.approvals.is_empty());
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        tool_messages(&requests[0]),
        [
            (
                "call-1".to_owned(),
                "The Vault holds no entry you may use.".to_owned()
            ),
            ("call-2".to_owned(), "42".to_owned()),
        ]
    );
}

fn too_large() -> Result<ModelReply, ModelFailure> {
    Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "the request is larger than the Model's context".to_owned(),
        partial_text: None,
        error_code: Some(neha::model::RunFailureCode::ContextTooLong),
        usage: Box::new(Usage::default()),
        context_too_large: true,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    })
}

fn compaction(messages: Vec<Message>) -> Compaction {
    Compaction {
        system: None,
        static_system_bytes: None,
        messages,
    }
}

#[tokio::test]
async fn every_request_reads_the_instruction_the_recorder_rebuilds() {
    let model = FakeModel::with(vec![
        call_reply("plan", json!({"entries": []})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    recorder
        .instructions
        .push_back(Some("the first instruction".to_owned()));
    recorder
        .instructions
        .push_back(Some("the second instruction".to_owned()));

    let (_, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("the request's instruction", Vec::new(), 100),
        )
        .await,
    );

    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some("the first instruction"),
        "the first request reads the rebuilt instruction"
    );
    assert_eq!(
        requests[1].messages[0].content.as_deref(),
        Some("the second instruction"),
        "the step after a record operation reads the rebuilt instruction"
    );
}

#[tokio::test]
async fn model_requests_track_static_system_bytes_through_instruction_and_compaction() {
    // Initial request, instruction refresh, and a compaction that replaces the
    // system prompt: each request carries the boundary matching its system.
    let model = FakeModel::with(vec![
        call_reply("plan", json!({"entries": []})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    recorder
        .instructions
        .extend([None, Some("rebuilt system".to_owned())]);
    recorder.instruction_statics.push_back(Some(7));
    let request = RunRequest::new("original system", vec![Message::user("hi")], 100)
        .with_static_system_bytes(Some(8));
    let (_, _, _) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].static_system_bytes,
            Some(8),
            "the initial request carries the caller's static boundary"
        );
        assert_eq!(
            requests[1].static_system_bytes,
            Some(7),
            "an instruction refresh replaces the boundary with the rebuilt one"
        );
    }

    // A pressure compaction that replaces the system prompt replaces its
    // boundary too.
    let model = FakeModel::with(vec![reply("done")]);
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(Compaction {
            system: Some("compacted system".to_owned()),
            static_system_bytes: Some(10),
            messages: vec![Message::user("summary")],
        })]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("go")], 10)
        .with_context_window(100)
        .with_static_system_bytes(Some(4));
    let (_, _, _) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);
    assert_eq!(
        model.requests.lock().unwrap()[0].static_system_bytes,
        Some(10),
        "a compaction with a new system carries its new static boundary"
    );

    // A compaction that keeps the system prompt keeps the boundary it had.
    let model = FakeModel::with(vec![reply("done")]);
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(Compaction {
            system: None,
            static_system_bytes: Some(99),
            messages: vec![Message::user("summary")],
        })]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("go")], 10)
        .with_context_window(100)
        .with_static_system_bytes(Some(4));
    let (_, _, _) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);
    assert_eq!(
        model.requests.lock().unwrap()[0].static_system_bytes,
        Some(4),
        "a compaction that keeps the system prompt keeps its boundary"
    );
}

#[tokio::test]
async fn a_request_keeps_its_instruction_when_the_recorder_has_none() {
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (_, _, _) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("the request's instruction", Vec::new(), 100),
        )
        .await,
    );

    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some("the request's instruction")
    );
}

#[tokio::test]
async fn a_step_reminder_merges_into_trailing_user_turn_and_rides_once() {
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        step_reminders: VecDeque::from([Some("[Task reminder] check status".to_owned()), None]),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("hello")], 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);

    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    // Step 1 merges onto the trailing User turn without creating consecutive User messages.
    assert_eq!(requests[0].messages.len(), 2);
    assert_eq!(requests[0].messages[0].content.as_deref(), Some("system"));
    assert_eq!(
        requests[0].messages[1].content.as_deref(),
        Some("hello\n\n[Task reminder] check status")
    );
    // Step 2 keeps history clean: the reminder rode step 1 only.
    assert!(
        requests[1].messages.iter().all(|msg| !msg
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("[Task reminder]")),
        "a step reminder must not persist into later steps"
    );
}

#[tokio::test]
async fn a_compaction_step_reminder_rides_the_compacted_request_immediately() {
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        step_reminder_on_compaction: Some("[Task reminder] re-anchored after compact".to_owned()),
        ..TestRecorder::default()
    };
    let request =
        RunRequest::new("system", vec![Message::user("go")], 100).with_context_window(200);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);
    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1);

    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]
            .messages
            .last()
            .and_then(|m| m.content.as_deref()),
        Some("summary\n\n[Task reminder] re-anchored after compact"),
        "post-compaction reminder must ride the compacted request itself"
    );
}

#[tokio::test]
async fn a_step_reminder_is_suppressed_when_tools_are_disabled() {
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "false"})),
        call_reply("shell", json!({"command": "false"})),
        call_reply("shell", json!({"command": "false"})),
        call_reply("shell", json!({"command": "false"})),
        call_reply("shell", json!({"command": "false"})),
        call_reply("shell", json!({"command": "false"})),
        reply("wrapped up"),
    ]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from(vec![shell_result(ActionStatus::Failed); 6])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder {
        // Steps 1..=6 return None; the 7th entry would fire on the tool-free
        // wrap-up turn if `disable_tools` did not suppress `step_reminder`.
        step_reminders: VecDeque::from([
            None,
            None,
            None,
            None,
            None,
            None,
            Some("[Task reminder] must not fire when tools disabled".to_owned()),
        ]),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100),
        )
        .await,
    );
    assert_eq!(text, "wrapped up");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    let wrap_up = requests.last().expect("wrap-up request");
    assert!(wrap_up.disable_tools);
    assert!(
        wrap_up.messages.iter().all(|msg| !msg
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("[Task reminder]")),
        "step_reminder must not fire on a tool-disabled wrap-up turn"
    );
}

#[tokio::test]
async fn a_one_shot_note_rides_only_the_request_that_reads_it() {
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        one_shot_notes: VecDeque::from([Some("the resumed step reads this".to_owned())]),
        ..TestRecorder::default()
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("hello")], 100),
        )
        .await,
    );
    assert_eq!(text, "done");
    assert!(succeeded);

    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some("system"),
        "the note never replaces the system Message"
    );
    assert_eq!(
        requests[0]
            .messages
            .last()
            .and_then(|message| message.content.as_deref()),
        Some("the resumed step reads this"),
        "the note is the projection's last turn"
    );
    assert!(
        requests[1]
            .messages
            .iter()
            .all(|message| message.content.as_deref() != Some("the resumed step reads this")),
        "the next step does not read the one-shot note: {:?}",
        requests[1].messages
    );
    assert_eq!(
        requests[1].messages[0].content.as_deref(),
        Some("system"),
        "the frozen instruction survives the step that read the note"
    );
}

#[tokio::test]
async fn a_compaction_refreshes_the_instruction_for_the_next_step() {
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        ..TestRecorder::default()
    };
    // The first request keeps the frozen instruction; only the request after
    // the compaction reads the rebuilt one.
    recorder.instructions.push_back(None);
    recorder
        .instructions
        .push_back(Some("the refreshed instruction".to_owned()));
    let request = RunRequest::new("the frozen instruction", vec![Message::user("go")], 100)
        .with_context_window(200);

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);
    assert!(succeeded);
    assert_eq!(
        recorder.compacted.len(),
        1,
        "the tiny window compacts before the first request"
    );

    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some("the frozen instruction")
    );
    assert_eq!(
        requests[1].messages[0].content.as_deref(),
        Some("the refreshed instruction"),
        "the request after a compaction reads the rebuilt instruction"
    );
}

#[tokio::test]
async fn the_projection_keeps_the_three_newest_tool_results_raw() {
    let history = vec![
        Message::user("go"),
        Message::tool_result_with_picture(
            "old",
            "a".repeat(4_000),
            Some(Picture {
                media_type: "image/jpeg",
                bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
                width: 1280,
                height: 800,
                display_width: 1280,
                display_height: 800,
            }),
        ),
        Message::tool_result("older", "b".repeat(4_000)),
        Message::tool_result("newest", "c".repeat(4_000)),
        Message::tool_result("newer", "d".repeat(4_000)),
    ];
    let model = FakeModel::with(vec![Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "unused".to_owned(),
        partial_text: None,
        error_code: None,
        usage: Box::new(Usage::default()),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    })]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let request = RunRequest::new("system", history, 100)
        .with_context_window(4_000)
        // The test measures the tool results, not the schema cost: a small
        // window would otherwise count the built-in schemas.
        .with_tools(Vec::new());

    let _ = run(&runtime, &model, &mut recorder, request).await;

    let requests = model.requests.lock().unwrap();
    let results = tool_messages(&requests[0]);
    assert_eq!(results.len(), 4, "every result still answers its call");
    assert!(
        results[0].1.contains("call old"),
        "the oldest result becomes a placeholder naming its call: {}",
        results[0].1
    );
    let pruned = requests[0]
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("old"))
        .expect("the pruned result still answers its call");
    assert!(
        pruned.pictures.is_empty(),
        "a pruned result drops the picture with its text"
    );
    for expected in ["b".repeat(4_000), "c".repeat(4_000), "d".repeat(4_000)] {
        assert!(
            results.iter().any(|(_, content)| *content == expected),
            "the three newest results stay raw"
        );
    }
    assert_eq!(
        recorder.compacted.len(),
        0,
        "a projection that fits after pruning takes no summary"
    );
    assert!(recorder.compactions.is_empty(), "the fake never compacted");
}

#[tokio::test]
async fn old_tool_results_prune_before_a_summary_when_the_threshold_is_reached() {
    // The window prunes at 8,625 tokens: clipping the oldest result's middle
    // to 4,096 + 1,024 characters brings the projection under the threshold,
    // so the request is sent without a summary.
    let history = vec![
        Message::user("go"),
        Message::tool_result("call-a", "A".repeat(9_000)),
        Message::tool_result("call-b", "B".repeat(9_000)),
        Message::tool_result("call-c", "C".repeat(9_000)),
        Message::tool_result("call-d", "D".repeat(9_000)),
    ];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    assert_eq!(context_threshold(11_000, 1_000), Some(8_625));
    let request = RunRequest::new("system", history, 1_000)
        .with_context_window(11_000)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert!(
        recorder.compacted.is_empty(),
        "clipping old tool results below the threshold needs no summary"
    );
    let requests = model.requests.lock().unwrap();
    let results = tool_messages(&requests[0]);
    assert_eq!(results.len(), 4, "every result still answers its call");
    assert!(results[0].1.starts_with(&"A".repeat(4_096)));
    assert!(results[0].1.ends_with(&"A".repeat(1_024)));
    assert!(results[0].1.contains("[... tool result middle pruned ...]"));
    for (id, content) in &results[1..] {
        assert_eq!(content.len(), 9_000, "{id} stays raw");
    }
}

#[tokio::test]
async fn a_summary_is_asked_only_when_pruning_still_reaches_the_threshold() {
    // The window prunes at 6,400 tokens. Clipping the oldest result still
    // leaves 8,047, and replacing it with a placeholder still leaves 6,784:
    // only then does the loop ask for a summary.
    let history = vec![
        Message::user("go"),
        Message::tool_result("call-a", "A".repeat(9_000)),
        Message::tool_result("call-b", "B".repeat(9_000)),
        Message::tool_result("call-c", "C".repeat(9_000)),
        Message::tool_result("call-d", "D".repeat(9_000)),
    ];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        ..TestRecorder::default()
    };
    assert_eq!(context_threshold(8_000, 100), Some(6_400));
    let request = RunRequest::new("system", history, 100)
        .with_context_window(8_000)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert_eq!(
        recorder.compacted.len(),
        1,
        "a projection that still reaches the threshold asks for a summary"
    );
    assert_eq!(
        recorder.compacted_retention,
        vec![retain_tokens(8_000, 100).unwrap()],
        "pressure compaction keeps the input budget's retention share"
    );
    assert!(
        recorder.compacted_tools[0].is_empty(),
        "the compaction reuses the request's empty tool table"
    );
    assert_eq!(
        recorder.compacted[0].1.len(),
        6,
        "the summary reads the raw Messages, not the pruned projection"
    );
    assert_eq!(
        recorder.compacted[0].1[2].content.as_deref(),
        Some("A".repeat(9_000).as_str())
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests[0].messages.len(), 2);
    assert_eq!(requests[0].messages[1], Message::user("summary"));
}

#[tokio::test]
async fn a_too_large_failure_in_a_window_with_no_input_space_does_not_compact() {
    // A one-token window cannot hold input and output: a Provider error ends
    // the run instead of trying to compact into it.
    let model = FakeModel::with(vec![too_large()]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("s")]))]),
        ..TestRecorder::default()
    };
    let request =
        RunRequest::new("system", vec![Message::user("x".repeat(400))], 1).with_context_window(1);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("larger than the Model's context"), "{text}");
    assert!(
        recorder.compacted.is_empty(),
        "a one-token window has no input space to compact into"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_window_smaller_than_the_models_output_still_compacts() {
    // The output reserve is capped at a quarter of the window, so a Model that
    // declares more output than its window still leaves three quarters for
    // input and can compact.
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("s")]))]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("x".repeat(400))], 200)
        .with_context_window(100)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1, "the window still compacts");
    assert_eq!(
        recorder.compacted_retention,
        vec![retain_tokens(100, 200).unwrap()]
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests[0].messages[1], Message::user("s"));
}

#[tokio::test]
async fn a_request_caps_its_reply_limit_into_the_room_the_projection_leaves() {
    // 4096/3072 with a 2,000-token input: the declared limit would be
    // refused for `prompt + max_tokens > window`, so the wire limit follows
    // the room the input leaves (less the estimate's safety margin).
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    assert_eq!(context_threshold(4_096, 3_072), Some(2_560));
    let request = RunRequest::new("system", vec![Message::user("x".repeat(7_994))], 3_072)
        .with_context_window(4_096)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert!(
        recorder.compacted.is_empty(),
        "the step is under its threshold"
    );
    assert_eq!(
        model.requests.lock().unwrap()[0].max_output,
        Some(2_032),
        "the wire limit is capped below the declared 3,072"
    );

    // A Model declared with an output limit as large as its window: the wire
    // limit first shrinks to the output reserve instead of asking for the
    // whole window.
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let request = RunRequest::new("system", vec![Message::user("x".repeat(7_994))], 9_000)
        .with_context_window(4_096)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert_eq!(model.requests.lock().unwrap()[0].max_output, Some(1_024));

    // When a Model's output limit was not stated by any authoritative source,
    // the loop omits the wire cap while keeping the internal reserve.
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let request = RunRequest::new("system", vec![Message::user("hello")], 8_192)
        .with_max_output_stated(false)
        .with_context_window(128_000)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert_eq!(model.requests.lock().unwrap()[0].max_output, None);
}

#[tokio::test]
async fn a_pressure_compaction_passes_the_retained_tail_budget() {
    // A large system prompt pushes this short Chat past the 775-token
    // threshold; the loop still hands the recorder a 144-token retained-tail
    // budget, and a recorder with no span to cut leaves the Chat whole.
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let system = "s".repeat(4_000);
    assert_eq!(context_threshold(1_000, 100), Some(775));
    let request = RunRequest::new(system.clone(), vec![Message::user("hi")], 100)
        .with_context_window(1_000)
        .with_tools(Vec::new());

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1, "the threshold was reached");
    assert_eq!(
        recorder.compacted_retention,
        vec![retain_tokens(1_000, 100).unwrap()]
    );
    assert_eq!(recorder.compacted_retention, vec![144]);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests[0].messages[0], Message::system(system));
    assert_eq!(requests[0].messages[1], Message::user("hi"));
}

#[tokio::test]
async fn an_over_budget_projection_compacts_once_with_a_new_prompt() {
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(Compaction {
            system: Some("system with new notes".to_owned()),
            static_system_bytes: None,
            messages: vec![Message::user("summary")],
        })]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("go")], 10).with_context_window(100);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1, "the step compacted once");
    assert_eq!(recorder.compacted[0].0, 1);
    assert_eq!(
        recorder.compacted_retention,
        vec![retain_tokens(100, 10).unwrap()]
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "the compacted step asked the Model once");
    assert_eq!(
        requests[0].messages[0],
        Message::system("system with new notes"),
        "the new notes reach the next request's system prompt"
    );
    assert_eq!(requests[0].messages[1], Message::user("summary"));
}

#[tokio::test]
async fn a_context_too_large_failure_retries_a_strictly_shorter_projection() {
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("s")]))]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("x".repeat(400))], 100)
        .with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1, "the failure compacted once");
    assert_eq!(
        recorder.compacted_retention,
        vec![0],
        "context-too-long recovery compacts with no retained tail"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "the request was retried once");
    assert_eq!(requests[1].messages[1], Message::user("s"));
}

#[tokio::test]
async fn an_unknown_window_still_retries_a_shorter_projection() {
    // Without a known window the loop cannot compact on its estimate, but a
    // Provider that reports the input as too long still gets one attempt.
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("s")]))]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("x".repeat(400))], 100);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.compacted.len(), 1);
    assert_eq!(
        recorder.compacted_retention,
        vec![0],
        "an unknown window's overflow recovery also retains no tail"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_context_too_large_failure_with_a_longer_projection_is_not_retried() {
    let model = FakeModel::with(vec![too_large()]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        ..TestRecorder::default()
    };
    let request =
        RunRequest::new("system", vec![Message::user("go")], 100).with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("larger than the Model's context"), "{text}");
    assert_eq!(recorder.compacted.len(), 1, "the loop asked once");
    assert_eq!(recorder.compacted_retention, vec![0]);
    assert_eq!(
        model.requests.lock().unwrap().len(),
        1,
        "a projection that is not shorter is not retried"
    );
}

#[tokio::test]
async fn a_context_too_large_failure_without_a_cut_ends_the_run() {
    let model = FakeModel::with(vec![too_large()]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let request =
        RunRequest::new("system", vec![Message::user("go")], 100).with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("larger than the Model's context"), "{text}");
    assert_eq!(recorder.compacted.len(), 1, "the loop asked once");
    assert_eq!(recorder.compacted_retention, vec![0]);
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_refused_request_is_slimmed_and_retried_when_the_compaction_returns_nothing() {
    // The Model cannot cut the history, so the only thing between the refusal
    // and the end of the Run is the deterministic slim: the pictures go, the
    // old results become placeholders, and the retry carries far less.
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("go"),
        Message::tool_result_with_pictures(
            "call-a",
            "A".repeat(12_000),
            vec![screenshot_picture()],
        ),
        Message::tool_result_with_pictures(
            "call-b",
            "B".repeat(12_000),
            vec![screenshot_picture()],
        ),
        Message::tool_result_with_pictures(
            "call-c",
            "C".repeat(12_000),
            vec![screenshot_picture()],
        ),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.compacted_modes,
        vec![CompactionMode::Overflow],
        "the compaction was asked once and produced nothing"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "the refusal is retried once");
    let retried = &requests[1];
    assert!(
        retried
            .messages
            .iter()
            .all(|message| message.pictures.is_empty()),
        "the slim retry carries no picture bytes"
    );
    let results: Vec<&str> = retried
        .messages
        .iter()
        .filter(|message| message.role == Role::Tool)
        .map(|message| message.content.as_deref().unwrap())
        .collect();
    assert_eq!(results.len(), 3, "every result still answers its call");
    assert!(
        results[0].starts_with("[tool result removed from context; call call-a"),
        "an old result becomes a placeholder: {}",
        results[0]
    );
    assert!(
        results[1].starts_with("[tool result removed from context; call call-b"),
        "the next old result becomes one too: {}",
        results[1]
    );
    assert_eq!(
        results[2],
        format!(
            "{}\n[image omitted due to context limit]",
            "C".repeat(12_000)
        ),
        "the newest result keeps its text and states the omitted picture"
    );
}

#[tokio::test]
async fn a_retry_that_only_drops_picture_bytes_is_accepted() {
    // The characters are identical and only the pictures leave, which is
    // cheaper for the Provider even though a character-only comparison would
    // say nothing changed.
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("look at the page"),
        Message::tool_result_with_pictures(
            "call-a",
            "rendered",
            vec![screenshot_picture(), screenshot_picture()],
        ),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(
        succeeded,
        "the smaller request is retried instead of ending"
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].messages[2].content.as_deref(),
        Some("rendered\n[image omitted due to context limit]"),
        "the result that fitted keeps its text and states the pictures left"
    );
    assert!(
        requests[1].messages[2].pictures.is_empty(),
        "the retry shed the picture bytes"
    );
}

#[tokio::test]
async fn the_overflow_slim_is_bounded_to_two_retries_and_a_third_refusal_ends_the_run() {
    // The Run-level compaction slot is spent once, but the zero-model slim may
    // retry twice with a tighter target each time: the first drops the
    // picture, the second clips the oversized newest result. A third refusal
    // ends the Run cleanly instead of looping until the budget runs out.
    let model = FakeModel::with(vec![too_large(), too_large(), too_large()]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("go"),
        Message::tool_result_with_pictures(
            "call-a",
            "A".repeat(12_000),
            vec![screenshot_picture()],
        ),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("larger than the Model's context"), "{text}");
    assert_eq!(
        recorder.compacted_modes,
        vec![CompactionMode::Overflow],
        "one recovery slot, not one per refusal"
    );
    assert_eq!(
        model.requests.lock().unwrap().len(),
        3,
        "the refused request, its two slimmed retries, and no loop"
    );
}

#[tokio::test]
async fn a_second_overflow_refusal_clips_the_newest_result_and_recovers() {
    // The first slim drops the picture; the second refusal tightens the target
    // and clips the oversized newest result while keeping a Record pointer.
    let model = FakeModel::with(vec![too_large(), too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("go"),
        Message::tool_result_with_pictures(
            "call-a",
            "A".repeat(12_000),
            vec![screenshot_picture()],
        ),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true)
        .with_tools(Vec::new());

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(recorder.compacted_modes, vec![CompactionMode::Overflow]);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[1].messages[2].pictures.is_empty(),
        "the first slim drops the picture"
    );
    assert!(
        requests[1].messages[2]
            .content
            .as_deref()
            .is_some_and(|content| content.ends_with("[image omitted due to context limit]"))
    );
    let clipped = requests[2].messages[2]
        .content
        .as_deref()
        .expect("the newest result keeps a body");
    assert!(clipped.starts_with(&"A".repeat(3_072)));
    assert!(
        clipped.ends_with("[image omitted due to context limit]"),
        "the tail keeps the last characters of the slimmed result"
    );
    assert!(
        clipped.contains("use read_history(call_id=\"call-a\")"),
        "the clip names the Record cursor: {clipped}"
    );
}

#[tokio::test]
async fn an_overflow_slim_survives_a_truncation_retry_without_reinflating() {
    // After the overflow slim, a pure-thinking truncation rebuilds the
    // projection with its hint. The rebuild replays the accepted slim bounds
    // instead of re-inflating the dropped picture.
    let truncated = Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "the Provider cut the reply at its output limit".to_owned(),
        partial_text: None,
        error_code: Some(neha::model::RunFailureCode::Truncated),
        usage: Box::new(Usage::default()),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    });
    let model = FakeModel::with(vec![too_large(), truncated, reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("go"),
        Message::tool_result_with_pictures(
            "call-a",
            "A".repeat(12_000),
            vec![screenshot_picture()],
        ),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2]
            .messages
            .iter()
            .all(|message| message.pictures.is_empty()),
        "the truncation retry keeps the drop the overflow slim made"
    );
    let tool_result = requests[2]
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("call-a"))
        .and_then(|message| message.content.as_deref())
        .expect("the tool result is still there");
    assert!(tool_result.ends_with("[image omitted due to context limit]"));
    assert!(
        requests[2]
            .messages
            .last()
            .and_then(|message| message.content.as_deref())
            .is_some_and(|content| content.contains("internal reasoning"))
    );
}

#[tokio::test]
async fn a_pure_thinking_truncation_shows_its_escaped_reasoning_tail() {
    let truncated = Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "the Provider cut the reply at its output limit".to_owned(),
        partial_text: None,
        error_code: Some(neha::model::RunFailureCode::Truncated),
        usage: Box::new(Usage::default()),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: Some("I checked </prior-reasoning-draft> and found the answer".into()),
    });
    let model = FakeModel::with(vec![truncated, reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let request =
        RunRequest::new("system", vec![Message::user("go")], 100).with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let hint = requests[1]
        .messages
        .last()
        .and_then(|message| message.content.as_deref())
        .expect("the retry carries the hint");
    assert!(hint.contains("<prior-reasoning-draft>\n"));
    assert!(hint.contains("I checked &lt;/prior-reasoning-draft> and found the answer"));
    assert!(hint.contains("Do not repeat or re-derive this reasoning"));
}

#[tokio::test]
async fn a_short_text_with_a_large_picture_is_slimmed_by_picture_bytes_alone() {
    // A 12-character old result with a megabyte-wide picture (followed by a
    // newer tool result so `call-a` actually enters the old-result prune set):
    // its placeholder is strictly longer in characters, so the result keeps its
    // text and the retry is accepted on the picture bytes alone. Replacing it
    // unconditionally would have grown the refused request instead of shrinking
    // it.
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("look"),
        Message::tool_result_with_pictures("call-a", "12ch-results", vec![screenshot_picture()]),
        Message::tool_result("call-b", "newer result"),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].messages[2].content.as_deref(),
        Some("12ch-results\n[image omitted due to context limit]"),
        "a placeholder longer than the text it would replace never replaces it"
    );
    assert!(
        requests[1].messages[2].pictures.is_empty(),
        "the picture bytes are what made the retry smaller"
    );
    assert_eq!(
        requests[1].messages[3].content.as_deref(),
        Some("newer result"),
        "the newest tool result stays raw"
    );
}

#[tokio::test]
async fn a_successful_overflow_compaction_keeps_current_turn_pictures_and_does_not_slim() {
    // When Overflow compaction succeeds and already shrinks the request, the
    // last-resort `slim_for_overflow` must NOT run on top of it: current-turn
    // pictures and retained tool results inside the compacted history survive.
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![
            Message::user("summary of earlier turns"),
            Message::user("inspect this screenshot").with_pictures(vec![screenshot_picture()]),
        ]))]),
        ..TestRecorder::default()
    };
    let history = vec![
        Message::user("x".repeat(20_000)),
        Message::user("inspect this screenshot").with_pictures(vec![screenshot_picture()]),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| !message.pictures.is_empty()),
        "successful Overflow compaction preserves its current-turn picture without last-resort slimming"
    );
}

#[tokio::test]
async fn retry_compositions_preserve_overflow_slim_and_silent_nudge() {
    // Composition A: an overflow last-resort slim drops pictures/old results,
    // and that slimmed retry returns `NO_REPLY`. The subsequent silent-nudge
    // retry must keep the slimmed shape rather than re-inflating the history.
    let delivered = Id::new();
    let model = FakeModel::with(vec![too_large(), silent_reply(), reply("report ready")]);
    let mut recorder = TestRecorder {
        deliveries: VecDeque::from([vec![delivery(delivered)], Vec::new()]),
        silent_nudge: Some("Answer the User with the Subagent's outcome.".to_owned()),
        ..TestRecorder::default()
    };
    let history = vec![
        Message::user("check status"),
        Message::tool_result_with_pictures(
            "call-old",
            "A".repeat(12_000),
            vec![screenshot_picture()],
        ),
        Message::tool_result("call-new", "B".repeat(40)),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true)
        .with_allow_silent(true);

    let (text, _, succeeded) =
        reply_outcome(run(&FakeRuntime::default(), &model, &mut recorder, request).await);

    assert_eq!(text, "report ready");
    assert!(succeeded);
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(
            requests[2]
                .messages
                .iter()
                .all(|message| message.pictures.is_empty()),
            "the silent-nudge retry keeps pictures dropped after overflow slimming"
        );
        assert!(
            requests[2]
                .messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("call-old"))
                .and_then(|message| message.content.as_deref())
                .is_some_and(|content| content.starts_with("[tool result removed")),
            "the silent-nudge retry keeps old tool results slimmed"
        );
        assert!(
            requests[2].messages.iter().any(|message| {
                message.content.as_deref().is_some_and(|content| {
                    content.contains("Answer the User with the Subagent's outcome.")
                })
            }),
            "the silent-nudge retry still carries the nudge"
        );
    }

    // Composition B: a silent-nudge retry hits `Truncated`. The truncation
    // retry must keep the active silent nudge alongside the truncation hint.
    let truncated = Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "the Provider cut the reply at its output limit".to_owned(),
        partial_text: None,
        error_code: Some(neha::model::RunFailureCode::Truncated),
        usage: Box::new(Usage::default()),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    });
    let model = FakeModel::with(vec![silent_reply(), truncated, reply("final answer")]);
    let mut recorder = TestRecorder {
        deliveries: VecDeque::from([vec![delivery(Id::new())], Vec::new()]),
        silent_nudge: Some("Answer the User with the Subagent's outcome.".to_owned()),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", Vec::new(), 100).with_allow_silent(true);

    let (text, _, succeeded) =
        reply_outcome(run(&FakeRuntime::default(), &model, &mut recorder, request).await);

    assert_eq!(text, "final answer");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2].messages.iter().any(|message| {
            message.content.as_deref().is_some_and(|content| {
                content.contains("Answer the User with the Subagent's outcome.")
            })
        }),
        "a truncation retry after a silent nudge still carries the silent nudge"
    );
}

#[tokio::test]
async fn an_overflow_retry_drops_the_continuation_and_the_anchor() {
    // A Provider-native continuation and the anchored token count both describe
    // the request that was refused. Keeping either would make the retry claim a
    // shape the Provider never counted.
    let continuation = Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "provider".to_owned(),
        model: "model".to_owned(),
        state: json!({"blocks": [{"type": "thinking", "signature": "sig"}]}),
    };
    let model = FakeModel::with(vec![
        Ok(ModelReply {
            content: Some("look".to_owned()),
            reasoning: None,
            tool_calls: vec![call("call-1", "read_file", json!({"path": "a.txt"}))],
            usage: Usage::default(),
            continuation: Some(continuation.clone()),
            web_activities: Vec::new(),
        }),
        too_large(),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![Message::tool_result_with_pictures(
        "call-old",
        "A".repeat(12_000),
        vec![screenshot_picture()],
    )];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[1].continuation,
        Some(continuation),
        "the step before the refusal still carries the reply's continuation"
    );
    assert_eq!(
        requests[2].continuation, None,
        "the slimmed retry drops the continuation describing the refused request"
    );
}

#[tokio::test]
async fn overflow_slim_after_appended_one_shot_note_does_not_panic() {
    // Regression: appending a long `one_shot_note` / hint to a projection
    // ending on a non-User turn must keep `Projection`'s unit arrays aligned
    // so Stage 3/5 overflow slimming on that trailing User turn never panics.
    let model = FakeModel::with(vec![too_large(), reply("recovered")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        one_shot_notes: VecDeque::from([Some("note ".repeat(2_500))]),
        ..TestRecorder::default()
    };
    let history = vec![
        Message::user("go"),
        Message::assistant_with_calls(None, vec![call("call-1", "read_file", json!({}))]),
        Message::tool_result("call-1", "ok"),
    ];
    let request = RunRequest::new("system", history, 100).with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "recovered");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let sent_note = requests[1]
        .messages
        .last()
        .unwrap()
        .content
        .as_deref()
        .unwrap();
    assert!(
        sent_note.len() < "note ".repeat(2_500).len(),
        "Stage 3/5 clipped the appended one-shot note cleanly"
    );
}

#[tokio::test]
async fn anchored_picture_only_overflow_slim_accepts_picture_drop() {
    // Regression: when Step 1's Provider anchor counted far fewer tokens than
    // the local heuristic, Step 2's picture-only overflow drop (which removes
    // picture bytes while adding a short 36-char omission marker on short text
    // below the Stage 5 floor) must compare in the same unanchored unit space
    // so the drop is accepted.
    let model = FakeModel::with(vec![
        Ok(ModelReply {
            content: None,
            reasoning: None,
            tool_calls: vec![call("call-1", "shell", json!({"command": "true"}))],
            usage: Usage {
                uncached_input: 5,
                ..Usage::default()
            },
            continuation: None,
            web_activities: Vec::new(),
        }),
        too_large(),
        reply("recovered without picture"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![Message::user("a".repeat(500)).with_pictures(vec![
        neha::computer::Picture {
            media_type: "image/jpeg",
            bytes: vec![0u8; 4096].into(),
            width: 1920,
            height: 1080,
            display_width: 1920,
            display_height: 1080,
        },
    ])];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "recovered without picture");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2].messages.iter().all(|m| m.pictures.is_empty()),
        "the slimmed retry stripped the screenshot and succeeded"
    );
}

#[tokio::test]
async fn an_overflow_retry_never_loses_the_active_plan() {
    // The last-resort slim keeps one raw tool result; the Model's own checklist
    // is older than that, and losing it would leave the Run without the plan it
    // is working through. Keep `plan_text` strictly longer than its ~111-char
    // placeholder so removing plan protection would genuinely replace it.
    let plan_text = format!(
        "plan recorded: 1/3 done — {}",
        "verify every requirement before moving on; ".repeat(6)
    );
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let history = vec![
        Message::user("finish three items"),
        Message::assistant_with_calls(
            None,
            vec![call(
                "call-plan",
                neha::tool::PLAN,
                json!({"entries": [{"title": "step 1", "state": "done"}]}),
            )],
        ),
        Message::tool_result("call-plan", plan_text.clone()),
        Message::tool_result_with_pictures(
            "call-a",
            "A".repeat(12_000),
            vec![screenshot_picture()],
        ),
        Message::tool_result_with_pictures(
            "call-b",
            "B".repeat(12_000),
            vec![screenshot_picture()],
        ),
    ];
    let request = RunRequest::new("system", history, 100)
        .with_context_window(1_000_000)
        .with_reads_images(true);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let retried = &requests[1];
    let plan_result = retried
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("call-plan"))
        .expect("the plan result is still there");
    assert_eq!(
        plan_result.content.as_deref(),
        Some(plan_text.as_str()),
        "the active checklist survives the slim"
    );
}

#[tokio::test]
async fn a_second_context_too_large_failure_ends_the_run() {
    let model = FakeModel::with(vec![too_large(), too_large()]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("s")]))]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("x".repeat(400))], 100)
        .with_context_window(1_000_000);

    let (_, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert_eq!(recorder.compacted.len(), 1, "only one compaction and retry");
    assert_eq!(recorder.compacted_retention, vec![0]);
    assert_eq!(model.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_pressure_compaction_does_not_spend_the_overflow_slot() {
    // The pressure compaction succeeds before the first request, yet that
    // request is still refused as too long. The passive recovery keeps its
    // own slot: it compacts once with no retained tail, retries once, and a
    // second refusal ends the run instead of retrying forever.
    let model = FakeModel::with(vec![too_large(), too_large()]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([
            Some(compaction(vec![Message::user(
                "summary of the long history",
            )])),
            Some(compaction(vec![Message::user("s")])),
        ]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", vec![Message::user("go")], 10).with_context_window(100);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("larger than the Model's context"), "{text}");
    assert_eq!(
        recorder.compacted_modes,
        vec![CompactionMode::Pressure, CompactionMode::Overflow],
        "each compaction path has its own slot"
    );
    assert_eq!(
        recorder.compacted_retention,
        vec![retain_tokens(100, 10).unwrap(), 0],
        "the pressure cut keeps a tail and the recovery keeps none"
    );
    assert_eq!(
        model.requests.lock().unwrap().len(),
        2,
        "the refused request and one compacted retry, no more"
    );
}

#[tokio::test]
async fn a_zero_retention_pressure_compaction_keeps_the_overflow_slot() {
    // A five-token window leaves no retention share: `retain_tokens` is zero,
    // which must not be mistaken for the passive recovery. The pressure
    // compaction still takes its own slot, and the later `ContextTooLong`
    // gets its one recovery and retry.
    assert_eq!(retain_tokens(5, 100), Some(0));
    let model = FakeModel::with(vec![too_large(), reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([
            Some(compaction(vec![Message::user("summary")])),
            Some(compaction(vec![Message::user("s")])),
        ]),
        ..TestRecorder::default()
    };
    let request =
        RunRequest::new("system", vec![Message::user("x".repeat(400))], 100).with_context_window(5);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.compacted_modes,
        vec![CompactionMode::Pressure, CompactionMode::Overflow],
        "a zero retention share does not turn pressure into recovery"
    );
    assert_eq!(recorder.compacted_retention, vec![0, 0]);
    assert_eq!(model.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_provider_error_that_is_not_context_length_does_not_compact() {
    let model = FakeModel::with(vec![Err(ModelFailure {
        code: neha::error::ErrorCode::InvalidArgument,
        detail: "the Provider rejected the request: unsupported context parameter".to_owned(),
        partial_text: None,
        error_code: Some(neha::model::RunFailureCode::RequestRejected),
        usage: Box::new(Usage::default()),
        context_too_large: false,
        budget_exceeded: false,
        truncated_tool_call: false,
        truncated_tool_name: None,
        partial_reasoning: None,
    })]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let request = RunRequest::new("system", vec![Message::user("x".repeat(400))], 100)
        .with_context_window(1_000_000);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert!(!succeeded);
    assert!(text.contains("unsupported context parameter"), "{text}");
    assert!(
        recorder.compacted.is_empty(),
        "an unrelated failure compacts nothing"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_unknown_window_neither_prunes_nor_compacts() {
    let mut long = "x".repeat(40_000);
    let history = vec![Message::user(std::mem::take(&mut long))];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        compactions: VecDeque::from([Some(compaction(vec![Message::user("summary")]))]),
        ..TestRecorder::default()
    };
    let request = RunRequest::new("system", history, 100);

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(recorder.compacted.is_empty());
    let requests = model.requests.lock().unwrap();
    assert_eq!(
        requests[0].messages[1].content.as_deref(),
        Some("x".repeat(40_000).as_str())
    );
}

/// The tools a run offers when its Bot can ask the User to take over.
fn takeover_tools() -> Vec<ToolSpec> {
    let mut tools = tools::specs();
    tools.push(tools::control_request_spec());

    tools
}

/// A reply whose Model answer stands a run aside for a takeover request.
fn takeover_reply() -> ModelReply {
    ModelReply {
        content: Some("I need you for this".to_owned()),
        reasoning: None,
        tool_calls: vec![call(
            "call-1",
            "request_control",
            json!({"reason": "Sign in to the bank, then tell me."}),
        )],
        usage: Usage {
            output: 4,
            ..Usage::default()
        },
        continuation: None,

        web_activities: Vec::new(),
    }
}

#[tokio::test]
async fn a_yield_before_an_action_leaves_it_unrun_and_unrecorded() {
    // The step asks for two actions; the run stands aside before the
    // second one.
    let model = FakeModel::with(vec![Ok(ModelReply {
        content: Some("look".to_owned()),
        reasoning: None,
        tool_calls: vec![
            call("call-1", "read_file", json!({"path": "a.txt"})),
            call(
                "call-2",
                "write_file",
                json!({"path": "b.txt", "content": "b"}),
            ),
        ],
        usage: Usage {
            output: 2,
            ..Usage::default()
        },
        continuation: None,

        web_activities: Vec::new(),
    })]);
    let runtime = FakeRuntime {
        yields: Mutex::new(VecDeque::from([None, Some(Yield::Control)])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let reason = stood_aside(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(reason, Yield::Control);
    // Only the first action ran and was recorded; the one the run stood
    // before runs nothing and is recorded neither as started nor finished.
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::ReadFile {
            path: "a.txt".to_owned(),
            offset: None,
            limit: None,
        }]
    );
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(recorder.finished.len(), 1);
    assert!(
        recorder.steps.is_empty(),
        "a step that stood aside does not complete"
    );
    // The Model's request for the step is recorded, so the record can
    // resume it.
    assert_eq!(recorder.replies.len(), 1);
    assert_eq!(recorder.replies[0].2.len(), 2);
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_yield_before_a_skill_script_leaves_it_unapproved_and_unrun() {
    // A skill script runs on the Computer, so a User who holds the screen
    // stands the run aside before the Space asks for an approval or
    // delivers the script.
    let model = FakeModel::with(vec![call_reply(
        "run_skill_script",
        json!({"skill": "weekly-report", "script": "collect.sh", "arguments": []}),
    )]);
    let runtime = FakeRuntime {
        yields: Mutex::new(VecDeque::from([Some(Yield::Control)])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let reason = stood_aside(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100),
        )
        .await,
    );

    assert_eq!(reason, Yield::Control);
    assert!(
        recorder.approvals.is_empty(),
        "a script the run will not start asks for no approval"
    );
    assert!(
        recorder.started.is_empty(),
        "the script is recorded neither as started nor as finished"
    );
    assert!(
        runtime.served.lock().unwrap().is_empty(),
        "the Space never delivered the script to the Computer"
    );
    assert_eq!(
        recorder.replies.len(),
        1,
        "the reply is recorded, so the record can resume the step"
    );
}

#[tokio::test]
async fn a_resumed_run_executes_the_action_it_stood_before_exactly_once() {
    // The Space rebuilds the step from the record: call 1 finished, call 2
    // is the one the run stood before.
    let calls = vec![
        recorded("call-1", "read_file", json!({"path": "a.txt"})),
        recorded(
            "call-2",
            "write_file",
            json!({"path": "b.txt", "content": "b"}),
        ),
    ];
    let history = vec![Message::tool_result("call-1", "42")];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: Some("look".to_owned()),
        calls,
        from: 1,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: false,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100).with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::WriteFile {
            path: "b.txt".to_owned(),
            content: "b".to_owned(),
        }],
        "the stood-aside action runs exactly once"
    );
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(recorder.steps[0].0, 1, "the resumed step completes");
    // A runtime that yields nothing keeps today's behavior: the run goes
    // on to the next step.
    assert_eq!(model.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_served_control_request_stands_the_run_aside_and_is_not_served_again() {
    let model = FakeModel::with(vec![Ok(takeover_reply()), reply("done")]);
    let runtime = FakeRuntime::default();
    *runtime.aside_after_serve.lock().unwrap() = Some(Yield::ControlRequest {
        reason: "Sign in to the bank, then tell me.".to_owned(),
    });
    let mut recorder = TestRecorder::default();

    let reason = stood_aside(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(takeover_tools()),
        )
        .await,
    );

    assert_eq!(
        reason,
        Yield::ControlRequest {
            reason: "Sign in to the bank, then tell me.".to_owned(),
        }
    );
    assert_eq!(
        *runtime.served.lock().unwrap(),
        [SpaceCall::ControlRequest {
            reason: "Sign in to the bank, then tell me.".to_owned(),
        }]
    );
    // The call is recorded as the answered action it is, so the resume
    // replays its result instead of asking the User twice.
    assert_eq!(recorder.started.len(), 1);
    assert_eq!(recorder.started[0].1, "request_control");
    assert_eq!(recorder.finished.len(), 1);
    assert_eq!(model.requests.lock().unwrap().len(), 1);

    // A run resumed after the record replays the answered call and asks
    // the Model for the next step.
    let calls = vec![recorded(
        "call-1",
        "request_control",
        json!({"reason": "Sign in to the bank, then tell me."}),
    )];
    let history = vec![Message::tool_result(
        "call-1",
        "I asked the User to take control of the screen.",
    )];
    let resume_model = FakeModel::with(vec![reply("done")]);
    let mut resumed = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: Some("I need you for this".to_owned()),
        calls,
        from: 1,
        approved_action: None,
        usage: Usage::default(),
        recovered: true,
        handoff: false,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };
    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &resume_model,
            &mut resumed,
            RunRequest::new("system", history, 100).with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        runtime.served.lock().unwrap().len(),
        1,
        "the resume replays the recorded answer instead of asking again"
    );
    assert!(
        resumed.started.is_empty(),
        "the answered call does not run again"
    );
    assert_eq!(resumed.steps[0].0, 1);
    assert_eq!(resume_model.requests.lock().unwrap().len(), 1);
}

/// One `screen_act` call that runs a single action without a trailing
/// picture, as a reply that needs only the input writes it.
fn act(action: Value) -> Value {
    json!({"actions": [action], "observe": false})
}

/// The calls of a reply made just before a User took the screen.
fn pre_handoff_calls() -> Vec<RecordedCall> {
    vec![
        recorded("call-1", "screenshot", json!({})),
        recorded(
            "call-2",
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        recorded(
            "call-3",
            "screen_act",
            act(json!({"kind": "type", "text": "hello"})),
        ),
    ]
}

#[tokio::test]
async fn the_loop_marks_which_computer_actions_change_the_screen() {
    // The runtime decides what a stale screen pauses; the loop tells it
    // which actions could touch the keyboard or mouse.
    let model = FakeModel::with(vec![
        calls_reply(vec![
            call("call-1", "shell", json!({"command": "pwd"})),
            call(
                "call-2",
                "screen_act",
                act(json!({"kind": "left_click", "x": 1, "y": 2})),
            ),
        ]),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let tools = tools::specs()
        .into_iter()
        .chain(tools::screen_specs())
        .collect();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100).with_tools(tools),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.input_checks.lock().unwrap(),
        vec![false, true],
        "only the click changes the screen's desktop"
    );
}

#[tokio::test]
async fn a_handoff_resume_refuses_a_read_only_batch_until_a_screenshot_runs() {
    // A cursor_position batch sends no input, but it is still a screen_act:
    // only the built-in screenshot satisfies the look the resumed run owes.
    let calls = vec![recorded(
        "call-2",
        "screen_act",
        act(json!({"kind": "left_click", "x": 1, "y": 2})),
    )];
    let model = FakeModel::with(vec![
        calls_reply(vec![call(
            "call-9",
            "screen_act",
            act(json!({"kind": "cursor_position"})),
        )]),
        call_reply("screenshot", json!({})),
        calls_reply(vec![call(
            "call-10",
            "screen_act",
            act(json!({"kind": "type", "text": "hi"})),
        )]),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(screenshot_picture()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 0,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: true,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true)
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [
            Action::Screen {
                command: neha::computer::ScreenCommand::Screenshot
            },
            Action::Screen {
                command: neha::computer::ScreenCommand::Type {
                    text: "hi".to_owned()
                }
            },
        ],
        "the batch is refused and only the screenshot unlocks the guard"
    );
    let skipped: Vec<&neha::record::SkippedCall> = recorder
        .skipped
        .iter()
        .flat_map(|(_, calls)| calls.iter())
        .collect();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(
        skipped[1].text.contains("Take a screenshot first"),
        "the refusal tells the Model what to do: {:?}",
        skipped[1]
    );
}

#[tokio::test]
async fn a_handoff_resume_records_the_actions_it_no_longer_runs_as_not_run() {
    // The User took the screen after the reply's screenshot ran: the
    // click and the typing it asked for were never made, and the screen
    // changed under them.
    let calls = pre_handoff_calls();
    let history = vec![Message::tool_result("call-1", "the old picture")];
    let model = FakeModel::with(vec![reply("looked again")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    recorder
        .instructions
        .push_back(Some("take a fresh screenshot".to_owned()));
    let resume = Resume {
        step: 1,
        content: Some("I will click and type".to_owned()),
        calls,
        from: 1,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: true,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100)
                .with_tools(tools::screen_specs())
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "looked again");
    assert!(succeeded);
    assert!(
        runtime.actions.lock().unwrap().is_empty(),
        "no click or type runs against the coordinates the reply assumed"
    );
    assert!(
        recorder.started.is_empty() && recorder.finished.is_empty(),
        "a call that never ran records no action"
    );
    assert_eq!(recorder.steps[0], (1, Usage::default(), 3));
    let skipped = &recorder.skipped[0].1;
    assert_eq!(skipped.len(), 2, "the click and the typing: {skipped:?}");
    assert_eq!(skipped[0].call, "call-2");
    assert_eq!(skipped[1].call, "call-3");
    for skip in skipped {
        assert!(
            skip.text.contains("did not run"),
            "the Model reads that the call never ran: {skip:?}"
        );
        assert!(skip.text.contains("screenshot"), "{skip:?}");
    }
    // The Model's next request carries the fresh-screenshot instruction
    // and one result per call of the reply, the skipped ones included.
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].messages[0].content.as_deref(),
        Some("take a fresh screenshot")
    );
    let results = tool_messages(&requests[0]);
    assert_eq!(results.len(), 3);
    assert_eq!(
        results[0],
        ("call-1".to_owned(), "the old picture".to_owned())
    );
    assert!(results[1].1.contains("did not run"));
    assert!(results[2].1.contains("did not run"));
}

#[tokio::test]
async fn a_replayed_screenshot_after_the_handoff_counts_as_the_observation() {
    // A restart after the screenshot's result and before the step's made
    // the resumed reply replay that picture. The record says it was taken
    // after the handoff resume, so it is the look the guard needs: the
    // click of the same reply is still refused, and the next decision may
    // act.
    let picture = screenshot_picture();
    let calls = vec![
        recorded("call-1", "screenshot", json!({})),
        recorded(
            "call-2",
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
    ];
    let history = vec![Message::tool_result_with_picture(
        "call-1",
        "the picture the reply was made without",
        Some(picture),
    )];
    let model = FakeModel::with(vec![
        call_reply(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 1,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: false,
        skipped: Vec::new(),
        observation_recorded: true,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true)
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::Screen {
            command: neha::computer::ScreenCommand::Pointer {
                pointer: neha::computer::Pointer::Click {
                    x: 10,
                    y: 20,
                    button: 1,
                    count: 1,
                }
            }
        }],
        "only the next decision's click runs"
    );
    let skipped = &recorder.skipped[0].1;
    assert_eq!(skipped.len(), 1, "the reply's own click is refused");
    assert!(
        skipped[0].text.contains("Take a screenshot first"),
        "{skipped:?}"
    );
    assert_eq!(recorder.started.len(), 1, "one action starts, in step 2");
    assert_eq!(recorder.started[0].0, 2);
}

#[tokio::test]
async fn a_screenshot_taken_before_the_handoff_is_no_observation() {
    // The reply ran its screenshot and then asked the User to take over.
    // The User changed the screen and gave it back: the replay of that
    // reply must not count the old picture as the fresh look, so the
    // Model's next click is refused and a new screenshot is required.
    let picture = screenshot_picture();
    let calls = vec![
        recorded("call-1", "screenshot", json!({})),
        recorded(
            "call-2",
            "request_control",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
    ];
    let history = vec![
        Message::tool_result_with_picture("call-1", "the old picture", Some(picture)),
        Message::tool_result("call-2", "I asked the User to take control of the screen."),
    ];
    let model = FakeModel::with(vec![
        // The decision made after the picture: it clicks on coordinates the
        // old picture showed.
        call_reply(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        call_reply("screenshot", json!({})),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(screenshot_picture()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 2,
        approved_action: None,
        usage: Usage::default(),
        recovered: true,
        handoff: true,
        skipped: Vec::new(),
        // The screenshot's result is in the record, but it predates the
        // handoff resume: the picture shows the screen the User changed.
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true)
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::Screen {
            command: neha::computer::ScreenCommand::Screenshot
        }],
        "the click on the old picture never runs; only the fresh screenshot does"
    );
    let skipped = &recorder.skipped;
    assert!(
        skipped[0].1.is_empty(),
        "the replayed reply ran both calls before the handoff: {skipped:?}"
    );
    assert_eq!(recorder.steps[0].2, 2);
    assert_eq!(skipped[1].0, 2);
    assert_eq!(skipped[1].1.len(), 1, "{skipped:?}");
    assert!(
        skipped[1].1[0].text.contains("Take a screenshot first"),
        "the Model is told to look again: {:?}",
        skipped[1].1
    );
    assert!(
        recorder
            .started
            .iter()
            .all(|(_, tool, _)| tool == "screenshot"),
        "no input action ever starts: {:?}",
        recorder.started
    );
    let requests = model.requests.lock().unwrap();
    assert!(
        tool_messages(&requests[1])
            .iter()
            .any(|(_, text)| text.contains("Take a screenshot first")),
        "the refusal reaches the Model: {:?}",
        tool_messages(&requests[1])
    );
}

#[tokio::test]
async fn a_control_wait_resume_does_not_count_an_older_screenshot() {
    // A reply after a handoff ran its screenshot and was then interrupted
    // by a User's control: the resume of that reply replays the picture,
    // but it predates this handoff resume too. The next decision's click
    // is refused until the Model takes a fresh picture.
    let picture = screenshot_picture();
    let calls = vec![
        recorded("call-1", "screenshot", json!({})),
        recorded(
            "call-2",
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
    ];
    let history = vec![Message::tool_result_with_picture(
        "call-1",
        "the picture taken before the User took the screen",
        Some(picture),
    )];
    let model = FakeModel::with(vec![
        call_reply(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        call_reply("screenshot", json!({})),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(screenshot_picture()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 1,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: true,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true)
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::Screen {
            command: neha::computer::ScreenCommand::Screenshot
        }],
        "the click on the old picture never runs; only the fresh screenshot does"
    );
    let skipped = &recorder.skipped;
    assert_eq!(skipped[0].0, 1, "the pending click is skipped: {skipped:?}");
    assert_eq!(skipped[0].1.len(), 1);
    assert_eq!(skipped[1].0, 2);
    assert!(
        skipped[1].1[0].text.contains("Take a screenshot first"),
        "the next decision's click is refused too: {:?}",
        skipped[1].1
    );
    assert!(
        recorder
            .started
            .iter()
            .all(|(_, tool, _)| tool == "screenshot"),
        "no input action ever starts: {:?}",
        recorder.started
    );
}

#[tokio::test]
async fn a_handoff_resume_reads_the_skips_a_wait_recorded() {
    // A wait recorded the call the run stood aside under: the resumed
    // step reads its result at its position and skips the rest of the
    // pre-handoff reply, so no call runs twice or goes missing.
    let skip_text = "the approved call did not run";
    let calls = vec![
        recorded("call-1", "shell", json!({"command": "a"})),
        recorded("call-2", "shell", json!({"command": "b"})),
    ];
    // The replayed result is the skip the wait recorded for call zero.
    let history = vec![Message::tool_result("call-1", skip_text)];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 1,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: true,
        skipped: vec![neha::record::SkippedCall {
            call: "call-1".to_owned(),
            text: skip_text.to_owned(),
            index: Some(0),
        }],
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100)
                .with_tools(tools::specs())
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        runtime.actions.lock().unwrap().is_empty(),
        "the pre-handoff reply runs nothing"
    );
    assert_eq!(recorder.steps[0].2, 2);
    let skipped = &recorder.skipped[0].1;
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(skipped[0].index, Some(0));
    assert_eq!(skipped[1].index, Some(1));
    let requests = model.requests.lock().unwrap();
    let results = tool_messages(&requests[0]);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].1, skip_text);
    assert!(
        results[1].1.contains("did not run"),
        "the second call is skipped too: {:?}",
        results[1]
    );
}

#[tokio::test]
async fn a_handoff_resume_refuses_input_before_the_screen_was_observed() {
    // The resumed step met a click it no longer runs, and the Model then
    // asked for typing without looking: the loop refuses it and takes the
    // screenshot the run needs.
    let calls = vec![recorded(
        "call-2",
        "screen_act",
        act(json!({"kind": "left_click", "x": 1, "y": 2})),
    )];
    let model = FakeModel::with(vec![
        calls_reply(vec![call(
            "call-9",
            "screen_act",
            act(json!({"kind": "type", "text": "hi"})),
        )]),
        call_reply("screenshot", json!({})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 0,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: true,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true)
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::Screen {
            command: neha::computer::ScreenCommand::Screenshot
        }],
        "the screen is observed before anything acts on it"
    );
    // The click of the pre-handoff reply and the typing of the next one
    // are both recorded as calls that did not run.
    let skipped: Vec<&neha::record::SkippedCall> = recorder
        .skipped
        .iter()
        .flat_map(|(_, calls)| calls.iter())
        .collect();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(skipped[0].text.contains("did not run"));
    assert!(
        skipped[1].text.contains("Take a screenshot first"),
        "the refusal tells the Model what to do: {:?}",
        skipped[1]
    );
    assert!(
        recorder
            .started
            .iter()
            .all(|(_, tool, _)| tool == "screenshot"),
        "no input action ever started: {:?}",
        recorder.started
    );
    // The Model's second request reads the refusal, and the third carries
    // the screenshot's result.
    let requests = model.requests.lock().unwrap();
    assert!(
        tool_messages(&requests[1])
            .iter()
            .any(|(_, text)| text.contains("Take a screenshot first")),
        "the refusal reaches the Model: {:?}",
        tool_messages(&requests[1])
    );
    assert_eq!(
        tool_messages(&requests[2])
            .last()
            .map(|(_, text)| text.as_str()),
        Some("42"),
        "the screenshot's result reaches the next request"
    );
}

/// The picture a successful screenshot hands the record.
fn screenshot_picture() -> Picture {
    Picture {
        media_type: "image/jpeg",
        bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
        width: 1280,
        height: 800,
        display_width: 1280,
        display_height: 800,
    }
}

#[tokio::test]
async fn a_post_handoff_reply_acts_only_after_the_model_decides_again() {
    // One reply asks for the screenshot and a click made without seeing
    // its picture: the screenshot runs, the click is refused, and the
    // Model decides again from the picture before any input runs.
    let model = FakeModel::with(vec![
        calls_reply(vec![
            call("call-1", "screenshot", json!({})),
            call(
                "call-2",
                "screen_act",
                act(json!({"kind": "left_click", "x": 10, "y": 20})),
            ),
        ]),
        call_reply(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(screenshot_picture()),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let actions = runtime.actions.lock().unwrap();
    assert_eq!(
        actions.len(),
        2,
        "the click of the screenshot's own reply never runs; the next decision's does: {actions:?}"
    );
    assert_eq!(
        actions[0],
        Action::Screen {
            command: neha::computer::ScreenCommand::Screenshot
        }
    );
    assert!(
        matches!(
            &actions[1],
            Action::Screen {
                command: neha::computer::ScreenCommand::Pointer {
                    pointer: neha::computer::Pointer::Click { x: 10, y: 20, .. }
                }
            }
        ),
        "the next decision's click runs: {:?}",
        actions[1]
    );
    drop(actions);
    let skipped: Vec<&neha::record::SkippedCall> = recorder
        .skipped
        .iter()
        .flat_map(|(_, calls)| calls.iter())
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].call, "call-2");
    assert!(
        skipped[0].text.contains("Take a screenshot first"),
        "{skipped:?}"
    );
    // The next request reads the refusal, so the Model knows to look.
    let requests = model.requests.lock().unwrap();
    assert!(
        tool_messages(&requests[1])
            .iter()
            .any(|(_, text)| text.contains("Take a screenshot first")),
        "the refusal reaches the Model: {:?}",
        tool_messages(&requests[1])
    );
}

#[tokio::test]
async fn a_failed_screenshot_does_not_clear_the_handoff_guard() {
    let model = FakeModel::with(vec![
        call_reply("screenshot", json!({})),
        call_reply(
            "screen_act",
            act(json!({"kind": "left_click", "x": 1, "y": 2})),
        ),
        reply("done"),
    ]);
    let runtime = FakeRuntime {
        picture: Some(screenshot_picture()),
        fail_screenshots: std::sync::Mutex::new(1),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::screen_specs())
                .with_observe_before_input(true),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        *runtime.actions.lock().unwrap(),
        [Action::Screen {
            command: neha::computer::ScreenCommand::Screenshot
        }],
        "the click after a failed screenshot is refused"
    );
    let skipped: Vec<&neha::record::SkippedCall> = recorder
        .skipped
        .iter()
        .flat_map(|(_, calls)| calls.iter())
        .collect();
    assert!(
        skipped.iter().any(|skip| skip.call == "call-1"),
        "the refused click is recorded: {skipped:?}"
    );
}

#[tokio::test]
async fn a_handoff_resume_skips_a_script_that_runs_on_the_computer() {
    // The reply made before the handoff asked for a skill's script. The
    // script is delivered to the Computer, so it is skipped like a shell
    // command: it asks nobody and runs nothing.
    let calls = vec![recorded(
        "call-1",
        "run_skill_script",
        json!({"skill": "weekly-report", "script": "collect.sh", "arguments": []}),
    )];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls,
        from: 0,
        approved_action: None,
        usage: Usage::default(),
        recovered: false,
        handoff: true,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: Vec::new(),
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100)
                .with_tools(tools::specs())
                .with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        runtime.served.lock().unwrap().is_empty(),
        "the script never reaches the Space"
    );
    assert!(
        recorder.approvals.is_empty(),
        "the skipped script asks nobody"
    );
    assert_eq!(recorder.steps[0], (1, Usage::default(), 1));
    let skipped = &recorder.skipped[0].1;
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].call, "call-1");
    assert!(skipped[0].text.contains("did not run"), "{skipped:?}");
}

#[test]
fn an_empty_final_reply_is_valid_only_when_the_run_allows_silence() {
    let refused = super::final_reply(None, Usage::default(), false);
    assert!(matches!(
        refused,
        RunOutcome::Reply {
            succeeded: false,
            ..
        }
    ));
    let silent = super::final_reply(None, Usage::default(), true);
    assert!(matches!(silent, RunOutcome::Reply { succeeded: true, text, .. } if text.is_empty()));
}

#[tokio::test]
async fn native_web_search_and_web_activities_reach_the_reply_and_the_step() {
    let spec = NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: false,
        max_uses: 6,
    };
    let activity = WebActivityRecord::search(
        vec!["rust news".to_owned()],
        vec![WebSource::new(
            "Rust",
            "https://example.com/rust",
            Some("A release".to_owned()),
        )],
    );
    let model = FakeModel::with(vec![Ok(ModelReply {
        content: Some("done".to_owned()),
        reasoning: None,
        tool_calls: Vec::new(),
        usage: Usage {
            output: 1,
            ..Usage::default()
        },
        continuation: None,
        web_activities: vec![activity.clone()],
    })]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let request = RunRequest::new("system", vec![Message::user("go")], 100)
        .with_native_web_search(Some(spec));

    let (text, _, succeeded) = reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        model.requests.lock().unwrap()[0].native_web_search,
        Some(spec),
        "the run's native web tools ride the Model request"
    );
    assert_eq!(
        recorder.reply_web_activities,
        vec![(1, vec![activity.clone()])]
    );
    assert_eq!(
        recorder.step_web_activities,
        vec![(1, vec![activity])],
        "the step keeps the web activity after the reply history is released"
    );
}

#[tokio::test]
async fn a_resumed_step_keeps_the_web_activities_its_reply_recorded() {
    let activity = WebActivityRecord::fetch(
        "https://example.com/page",
        vec![WebSource::new("Page", "https://example.com/page", None)],
    );
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();
    let resume = Resume {
        step: 1,
        content: None,
        calls: Vec::new(),
        from: 0,
        approved_action: None,
        usage: Usage::default(),
        recovered: true,
        handoff: false,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
        web_activities: vec![activity.clone()],
    };

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100).with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.step_web_activities[0],
        (1, vec![activity]),
        "a resumed step records the activity its reply carried"
    );
}

#[tokio::test]
async fn web_tools_are_served_by_the_space_without_a_computer_action() {
    let model = FakeModel::with(vec![
        calls_reply(vec![
            call("call-1", "web_search", json!({"query": "news"})),
            call(
                "call-2",
                "web_fetch",
                json!({"url": "https://example.com/a"}),
            ),
        ]),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder::default();

    let (text, _, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("go")], 100).with_tools(tools::specs()),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    let served = runtime.served.lock().unwrap().clone();
    assert_eq!(
        served,
        vec![
            SpaceCall::WebSearch {
                query: "news".to_owned(),
            },
            SpaceCall::WebFetch {
                url: "https://example.com/a".to_owned(),
                offset: None,
                max_chars: None,
            },
        ],
        "the Space serves both web tools"
    );
    assert!(
        runtime.actions.lock().unwrap().is_empty(),
        "no web tool reaches the Computer"
    );
    assert!(
        runtime.input_checks.lock().unwrap().is_empty(),
        "a web tool standoff never asks the screen guard"
    );
}

#[tokio::test]
async fn a_served_call_usage_reaches_the_step_and_the_run_outcome() {
    let first_reply = calls_reply(vec![call("call-1", "web_search", json!({"query": "news"}))])
        .expect("the reply");
    let final_reply = reply("done").expect("the reply");
    let search_usage = Usage {
        web_search_requests: 2,
        ..Usage::default()
    };
    let model = FakeModel::with(vec![Ok(first_reply.clone()), Ok(final_reply.clone())]);
    let runtime = FakeRuntime {
        served_results: Mutex::new(VecDeque::from([ActionResult::succeeded(ToolOutput::full(
            "{}",
        ))
        .with_usage(search_usage)])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();

    let (text, usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", Vec::new(), 100).with_tools(tools::specs()),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        recorder.steps,
        [
            (1, first_reply.usage + search_usage, 1),
            (2, final_reply.usage, 0),
        ],
        "the step keeps its reply usage plus what the served search spent"
    );
    assert_eq!(
        usage,
        first_reply.usage + search_usage + final_reply.usage,
        "the run outcome carries the search usage once"
    );
    assert_eq!(usage.web_search_requests, 2);
}

#[tokio::test]
async fn a_resumed_step_counts_only_the_calls_it_serves() {
    let approved_action = Id::new();
    let calls = vec![
        recorded("call-1", "web_search", json!({"query": "news"})),
        recorded("call-2", "shell", json!({"command": "true"})),
    ];
    // The Space rebuilt the replayed search's result at the end of the
    // history, so the resumed step never serves the search again.
    let history = vec![Message::tool_result("call-1", "{\"results\":[]}")];
    let resume_usage = Usage {
        output: 3,
        ..Usage::default()
    };
    let served_usage = Usage {
        web_search_requests: 1,
        ..Usage::default()
    };
    let final_reply = reply("done").expect("the reply");
    let model = FakeModel::with(vec![Ok(final_reply.clone())]);
    let runtime = FakeRuntime {
        shell_results: Mutex::new(VecDeque::from([ActionResult::succeeded(ToolOutput::full(
            "42",
        ))
        .with_usage(served_usage)])),
        ..FakeRuntime::default()
    };
    let mut recorder = TestRecorder::default();
    let mut resume = resume(calls, 1, approved_action);
    resume.usage = resume_usage;

    let (text, usage, succeeded) = reply_outcome(
        run(
            &runtime,
            &model,
            &mut recorder,
            RunRequest::new("system", history, 100).with_resume(resume),
        )
        .await,
    );

    assert_eq!(text, "done");
    assert!(succeeded);
    assert!(
        runtime.served.lock().unwrap().is_empty(),
        "the replayed web_search is not served again"
    );
    assert_eq!(
        recorder.steps,
        [
            (2, resume_usage + served_usage, 2),
            (3, final_reply.usage, 0),
        ],
        "only the shell call the resume served adds usage to the step"
    );
    assert_eq!(usage, resume_usage + served_usage + final_reply.usage);
    assert_eq!(
        usage.web_search_requests, 1,
        "the replayed search's usage is not counted twice"
    );
}

fn web_plan(
    native_web_search: Option<NativeWebSearchSpec>,
    offer_web_search: bool,
    offer_web_fetch: bool,
) -> WebSearchStepPlan {
    WebSearchStepPlan {
        native_web_search,
        offer_web_search,
        offer_web_fetch,
    }
}

fn tool_names(tools: &[ToolSpec]) -> Vec<String> {
    tools.iter().map(|tool| tool.name.clone()).collect()
}

#[tokio::test]
async fn a_step_web_search_plan_swaps_only_the_web_tools_between_requests() {
    let native = NativeWebSearchSpec {
        enable_search: true,
        enable_fetch: true,
        max_uses: 6,
    };
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        web_search_plans: VecDeque::from([
            Some(web_plan(None, true, true)),
            Some(web_plan(Some(native), false, true)),
        ]),
        ..TestRecorder::default()
    };
    let initial: Vec<ToolSpec> = tools::specs()
        .into_iter()
        .filter(|spec| spec.name == tools::SHELL || spec.name == tools::READ_FILE)
        .collect();
    let request = RunRequest::new("system", Vec::new(), 100)
        .with_tools(initial)
        .with_native_web_search(None);

    let outcome = run(&runtime, &model, &mut recorder, request).await.unwrap();

    assert!(matches!(
        outcome,
        RunOutcome::Reply {
            succeeded: true,
            ..
        }
    ));
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].native_web_search, None);
    assert_eq!(
        tool_names(&requests[0].tools),
        ["shell", "read_file", "web_search", "web_fetch"],
        "the first step's plan adds the built-in web tools"
    );
    assert_eq!(requests[1].native_web_search, Some(native));
    assert_eq!(
        tool_names(&requests[1].tools),
        ["shell", "read_file", "web_fetch"],
        "the second step's plan removes web_search and keeps the rest in order"
    );
    assert_eq!(
        recorder.web_search_plan_calls, 2,
        "every Model step asks for its web plan"
    );
}

#[tokio::test]
async fn an_unchanged_step_web_search_plan_keeps_the_tool_order() {
    let model = FakeModel::with(vec![
        call_reply("shell", json!({"command": "true"})),
        reply("done"),
    ]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        web_search_plans: VecDeque::from([
            Some(web_plan(None, true, true)),
            Some(web_plan(None, true, true)),
        ]),
        ..TestRecorder::default()
    };
    let mut initial = tools::specs();
    initial.push(ToolSpec {
        name: "marker".to_owned(),
        description: "A tool a later load appended after the web tools.".to_owned(),
        parameters: json!({"type": "object"}),
    });
    let expected: Vec<String> = initial.iter().map(|tool| tool.name.clone()).collect();
    let request = RunRequest::new("system", Vec::new(), 100).with_tools(initial);

    let outcome = run(&runtime, &model, &mut recorder, request).await.unwrap();

    assert!(matches!(
        outcome,
        RunOutcome::Reply {
            succeeded: true,
            ..
        }
    ));
    let requests = model.requests.lock().unwrap();
    assert_eq!(tool_names(&requests[0].tools), expected);
    assert_eq!(
        tool_names(&requests[1].tools),
        expected,
        "an unchanged plan touches no tool and keeps the cached prefix order"
    );
}

#[tokio::test]
async fn a_resumed_step_uses_the_refreshed_web_tools() {
    let approved_action = Id::new();
    let calls = vec![recorded("call-1", "web_search", json!({"query": "news"}))];
    let model = FakeModel::with(vec![reply("done")]);
    let runtime = FakeRuntime::default();
    let mut recorder = TestRecorder {
        web_search_plans: VecDeque::from([Some(web_plan(None, true, true))]),
        ..TestRecorder::default()
    };
    let initial: Vec<ToolSpec> = tools::specs()
        .into_iter()
        .filter(|spec| spec.name != tools::WEB_SEARCH && spec.name != tools::WEB_FETCH)
        .collect();
    let request = RunRequest::new("system", Vec::new(), 100)
        .with_tools(initial)
        .with_resume(resume(calls, 0, approved_action));

    let (text, _usage, succeeded) =
        reply_outcome(run(&runtime, &model, &mut recorder, request).await);

    assert_eq!(text, "done");
    assert!(succeeded);
    assert_eq!(
        runtime.served.lock().unwrap().len(),
        1,
        "the resumed step's recorded web_search is offered by the refreshed plan"
    );
    assert!(matches!(
        runtime.served.lock().unwrap().first(),
        Some(SpaceCall::WebSearch { query }) if query == "news"
    ));
    assert_eq!(
        recorder.web_search_plan_calls, 2,
        "the resumed step refreshes its tools too, before the next request"
    );
}

#[tokio::test]
async fn multi_step_tool_round_retains_each_assistant_turns_continuation() {
    let cont1 = Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "prov-1".to_owned(),
        model: "claude-sonnet-4".to_owned(),
        state: json!({
            "thinking_budget": 4096,
            "blocks": [
                {"type": "thinking", "thinking": "step 1", "signature": "sig-1"},
                {"type": "tool_use", "id": "call-1", "name": "shell", "input": {"command": "echo 1"}}
            ]
        }),
    };
    let cont2 = Continuation {
        protocol: "anthropic_messages".to_owned(),
        provider: "prov-1".to_owned(),
        model: "claude-sonnet-4".to_owned(),
        state: json!({
            "thinking_budget": 4096,
            "blocks": [
                {"type": "thinking", "thinking": "step 2", "signature": "sig-2"},
                {"type": "tool_use", "id": "call-2", "name": "shell", "input": {"command": "echo 2"}}
            ]
        }),
    };
    let mut step1 =
        calls_reply(vec![call("call-1", "shell", json!({"command": "echo 1"}))]).unwrap();
    step1.continuation = Some(cont1.clone());
    let mut step2 =
        calls_reply(vec![call("call-2", "shell", json!({"command": "echo 2"}))]).unwrap();
    step2.continuation = Some(cont2.clone());
    let model = FakeModel::with(vec![Ok(step1), Ok(step2), reply("all done")]);
    let mut recorder = TestRecorder::default();

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("run two steps")], 100),
        )
        .await,
    );

    assert_eq!(text, "all done");
    assert!(succeeded);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let step3_assistants: Vec<&Message> = requests[2]
        .messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .collect();
    assert_eq!(step3_assistants.len(), 2);
    assert_eq!(
        step3_assistants[0].continuation.as_ref(),
        Some(&cont1),
        "earlier assistant turn keeps its continuation across later steps of the same Run"
    );
    assert_eq!(
        step3_assistants[1].continuation.as_ref(),
        Some(&cont2),
        "latest assistant turn keeps its own continuation"
    );
}

#[tokio::test]
async fn pre_text_steer_preempts_in_flight_attempt_once_per_step_and_never_self_preempts() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct BlockingOnceModel {
        calls: AtomicUsize,
        requests: Mutex<Vec<ModelRequest>>,
    }

    impl Model for BlockingOnceModel {
        async fn complete(&self, request: ModelRequest) -> Result<ModelReply, ModelFailure> {
            let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
            self.requests.lock().unwrap().push(request);
            if attempt == 0 {
                std::future::pending::<()>().await;
            }
            Ok(ModelReply {
                content: Some("answered with updated steer".to_owned()),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: Usage::default(),
                continuation: None,
                web_activities: Vec::new(),
            })
        }
    }

    let initial_steer_id = Id::new();
    let new_steer_id = Id::new();
    let initial_steer = Steer {
        message: initial_steer_id,
        text: "initial steer already in request".to_owned(),
        pictures: Vec::new(),
    };
    let fresh_steer = Steer {
        message: new_steer_id,
        text: "Wait, add the mechanics question on slide 3".to_owned(),
        pictures: Vec::new(),
    };

    let model = BlockingOnceModel {
        calls: AtomicUsize::new(0),
        requests: Mutex::new(Vec::new()),
    };
    let mut recorder = TestRecorder {
        // First read (step top) returns initial_steer; second read (after
        // preemption) returns both initial_steer (still unconsumed in State)
        // and fresh_steer — proving initial_steer is never duplicated.
        steers: VecDeque::from([
            vec![initial_steer.clone()],
            vec![initial_steer, fresh_steer],
        ]),
        preempt_triggers: Mutex::new(VecDeque::from([true, true])),
        ..TestRecorder::default()
    };

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("make a 10-slide deck")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "answered with updated steer");
    // Waiter received `initial_steer_id` as `already_seen` and was invoked only
    // once because the per-step cap is 1.
    let waiter_calls = recorder.preempt_seen.lock().unwrap();
    assert_eq!(waiter_calls.len(), 1);
    assert_eq!(waiter_calls[0], vec![initial_steer_id]);

    // The aborted first attempt was dropped and the second attempt carried both
    // steers cleanly without duplicating `initial_steer`.
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let second_user_texts: Vec<&str> = requests[1]
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .filter_map(|message| message.content.as_deref())
        .collect();
    assert_eq!(
        second_user_texts,
        vec![
            "make a 10-slide deck",
            "initial steer already in request",
            "Wait, add the mechanics question on slide 3",
        ]
    );
    assert_eq!(
        recorder.consumed_steers,
        vec![vec![initial_steer_id, new_steer_id]]
    );
}

#[tokio::test]
async fn budget_pressure_nudges_once_then_runs_tool_free_final_wrap_up_reply() {
    let model = FakeModel::with(vec![
        shell_call("echo step1"),
        shell_call("echo step2"),
        Ok(ModelReply {
            content: Some("Morning briefing summary from what I gathered.".to_owned()),
            reasoning: None,
            tool_calls: Vec::new(),
            usage: Usage::default(),
            continuation: None,
            web_activities: Vec::new(),
        }),
    ]);
    let mut recorder = TestRecorder {
        budget_pressures: VecDeque::from([
            BudgetPressure::Approaching(BudgetKind::WallClock),
            BudgetPressure::FinalWrapUp(BudgetKind::WallClock),
        ]),
        ..TestRecorder::default()
    };

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("morning digest")], 100),
        )
        .await,
    );

    assert!(
        succeeded,
        "wrap-up turn should deliver partial result cleanly"
    );
    assert_eq!(text, "Morning briefing summary from what I gathered.");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    // Step 1 never gets a wrap-up hint.
    assert!(!requests[0].disable_tools);
    // Step 2 receives the approaching reminder with tools still enabled.
    assert!(!requests[1].disable_tools);
    assert!(
        requests[1]
            .messages
            .last()
            .and_then(|msg| msg.content.as_deref())
            .is_some_and(|text| text.contains("approaching its single-run time limit"))
    );
    // Step 3 disables tools for one final synthesis turn.
    assert!(requests[2].disable_tools);
    assert!(
        requests[2]
            .messages
            .last()
            .and_then(|msg| msg.content.as_deref())
            .is_some_and(|text| text.contains("tools are disabled for this final reply"))
    );
}

#[test]
fn subagent_budget_hints_address_the_parent_bot_without_the_main_user_copy() {
    let approaching =
        super::budget_approaching_hint(BudgetKind::WallClock, super::LongRunCheckpoint::Subagent);
    assert!(approaching.contains("Subagent"), "{approaching}");
    assert!(approaching.contains("parent Bot"), "{approaching}");
    assert!(approaching.contains("session ID"), "{approaching}");
    assert!(approaching.contains("worktree"), "{approaching}");
    assert!(
        approaching.contains("long-running commands"),
        "{approaching}"
    );
    assert!(
        !approaching.contains("so the User can continue"),
        "{approaching}"
    );

    let wrap_up =
        super::budget_final_wrap_up_hint(BudgetKind::Actions, super::LongRunCheckpoint::Subagent);
    assert!(wrap_up.contains("Status: partial"), "{wrap_up}");
    assert!(wrap_up.contains("parent Bot"), "{wrap_up}");
    assert!(wrap_up.contains("subagent_send"), "{wrap_up}");
    assert!(wrap_up.contains("tools are disabled"), "{wrap_up}");
    assert!(!wrap_up.contains("so the User can continue"), "{wrap_up}");

    let main = super::budget_final_wrap_up_hint(
        BudgetKind::WallClock,
        super::LongRunCheckpoint::Interactive,
    );
    assert!(main.contains("so the User can continue"), "{main}");
}

#[tokio::test]
async fn budget_final_wrap_up_stops_cleanly_if_model_still_emits_tool_calls() {
    let model = FakeModel::with(vec![shell_call("echo step1"), shell_call("echo ignored")]);
    let mut recorder = TestRecorder {
        budget_pressures: VecDeque::from([BudgetPressure::FinalWrapUp(BudgetKind::WallClock)]),
        ..TestRecorder::default()
    };

    let outcome = run(
        &FakeRuntime::default(),
        &model,
        &mut recorder,
        RunRequest::new("system", vec![Message::user("morning digest")], 100),
    )
    .await
    .unwrap();

    match outcome {
        RunOutcome::Reply {
            succeeded,
            error_code,
            text,
            ..
        } => {
            assert!(!succeeded);
            assert_eq!(
                error_code,
                Some(neha::model::RunFailureCode::BudgetExceeded)
            );
            assert!(text.contains("wall-clock limit"), "{text}");
        }
        other => panic!("expected BudgetExceeded reply, got {other:?}"),
    }
    assert_eq!(recorder.started.len(), 1, "second call must not execute");
}

#[tokio::test]
async fn refused_question_calls_trip_the_failure_breaker() {
    let mut replies = Vec::new();
    for i in 1..=6 {
        replies.push(Ok(ModelReply {
            content: None,
            reasoning: None,
            tool_calls: vec![call(
                &format!("q{i}"),
                "ask_user",
                json!({"question": format!("Need confirmation {i}?")}),
            )],
            usage: Usage::default(),
            continuation: None,
            web_activities: Vec::new(),
        }));
    }
    replies.push(Ok(ModelReply {
        content: Some("Stopped asking and summarized what I have.".to_owned()),
        reasoning: None,
        tool_calls: Vec::new(),
        usage: Usage::default(),
        continuation: None,
        web_activities: Vec::new(),
    }));
    let model = FakeModel::with(replies);
    let mut recorder = TestRecorder {
        question_answers: VecDeque::from(vec![
            QuestionAnswer::Refused(
                "unattended wait expired".to_owned()
            );
            6
        ]),
        ..TestRecorder::default()
    };

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("run digest")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "Stopped asking and summarized what I have.");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert!(
        requests[6].disable_tools,
        "sixth consecutive refused ask_user must trip the failure breaker"
    );
}

#[tokio::test]
async fn answered_question_resets_refused_question_failure_streak() {
    let mut replies = Vec::new();
    for i in 1..=7 {
        replies.push(Ok(ModelReply {
            content: None,
            reasoning: None,
            tool_calls: vec![call(
                &format!("q{i}"),
                "ask_user",
                json!({"question": format!("Confirm {i}?")}),
            )],
            usage: Usage::default(),
            continuation: None,
            web_activities: Vec::new(),
        }));
    }
    replies.push(Ok(ModelReply {
        content: Some("done".to_owned()),
        reasoning: None,
        tool_calls: Vec::new(),
        usage: Usage::default(),
        continuation: None,
        web_activities: Vec::new(),
    }));
    let model = FakeModel::with(replies);
    let mut recorder = TestRecorder {
        question_answers: VecDeque::from([
            QuestionAnswer::Refused("expired".to_owned()),
            QuestionAnswer::Refused("expired".to_owned()),
            QuestionAnswer::Refused("expired".to_owned()),
            QuestionAnswer::Answered("yes".to_owned()),
            QuestionAnswer::Refused("expired".to_owned()),
            QuestionAnswer::Refused("expired".to_owned()),
            QuestionAnswer::Refused("expired".to_owned()),
        ]),
        ..TestRecorder::default()
    };

    let (text, _usage, succeeded) = reply_outcome(
        run(
            &FakeRuntime::default(),
            &model,
            &mut recorder,
            RunRequest::new("system", vec![Message::user("run")], 100),
        )
        .await,
    );

    assert!(succeeded);
    assert_eq!(text, "done");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 8);
    assert!(
        requests.iter().all(|req| !req.disable_tools),
        "interleaved answered question must clear the failure streak before 6"
    );
}

#[test]
fn history_started_background_process_requires_succeeded_background_start() {
    let fg_call = call("fg", "process_start", json!({"command": "echo hi"}));
    let mut fg_msg = Message::assistant("");
    fg_msg.tool_calls.push(fg_call);
    assert!(
        !super::history_started_background_process(&[
            fg_msg,
            Message::tool_result("fg", r#"{"session":"sess-fg"}"#),
        ]),
        "foreground process_start must not latch background delegation"
    );

    let failed_bg = call(
        "bg-fail",
        "process_start",
        json!({"command": "agy -p hi", "background": true}),
    );
    let mut failed_msg = Message::assistant("");
    failed_msg.tool_calls.push(failed_bg);
    assert!(
        !super::history_started_background_process(&[
            failed_msg,
            Message::tool_result("bg-fail", "this Bot already runs 6 background sessions"),
        ]),
        "failed or refused background process_start must not latch"
    );

    let explicit_bg = call(
        "bg-ok",
        "process_start",
        json!({"command": "agy -p hi", "background": true}),
    );
    let mut explicit_msg = Message::assistant("");
    explicit_msg.tool_calls.push(explicit_bg);
    assert!(
        super::history_started_background_process(&[
            explicit_msg,
            Message::tool_result("bg-ok", r#"{"session":"sess-bg"}"#),
        ]),
        "succeeded explicit background process_start must latch"
    );

    let inferred_bg = call(
        "bg-watch",
        "process_start",
        json!({"command": "agy -p hi", "watch_idle_secs": 180}),
    );
    let mut inferred_msg = Message::assistant("");
    inferred_msg.tool_calls.push(inferred_bg);
    assert!(
        super::history_started_background_process(&[
            inferred_msg,
            Message::tool_result("bg-watch", r#"{"session":"sess-watch"}"#),
        ]),
        "succeeded process_start with background inferred from watch_idle_secs must latch"
    );
}

#[tokio::test]
async fn background_process_start_latch_handles_foreground_failed_and_compacted_runs() {
    let checkpoint_for = |start_args: serde_json::Value,
                          process_result: ActionResult,
                          compact_at_step_8: bool| async move {
        let mut replies = vec![Ok(calls_reply_plain(vec![call(
            "ps-1",
            "process_start",
            start_args,
        )]))];
        if compact_at_step_8 {
            // Trigger passive overflow compaction at step 8, wiping step 7's
            // assistant `tool_calls` from `messages` before rebuilding step 8.
            replies.push(too_large());
        }
        replies.push(Ok(ModelReply {
            content: Some("done".to_owned()),
            reasoning: None,
            tool_calls: Vec::new(),
            usage: Usage::default(),
            continuation: None,
            web_activities: Vec::new(),
        }));
        let model = FakeModel::with(replies);
        let runtime = FakeRuntime {
            process_results: Mutex::new(VecDeque::from([process_result])),
            ..FakeRuntime::default()
        };
        let mut recorder = TestRecorder::default();
        let mut request =
            RunRequest::new("system", vec![Message::user("investigate")], 100).with_start_step(7);
        if compact_at_step_8 {
            request = request.with_context_window(1_000_000);
            recorder.compactions = VecDeque::from([Some(Compaction {
                system: None,
                static_system_bytes: None,
                messages: vec![Message::user("[Compacted summary]")],
            })]);
        }
        let (_text, _usage, succeeded) =
            reply_outcome(run(&runtime, &model, &mut recorder, request).await);
        assert!(succeeded);
        let requests = model.requests.lock().unwrap();
        let final_req = requests.last().expect("final step 8 request");
        if compact_at_step_8 {
            assert_eq!(recorder.compacted.len(), 1);
            assert!(
                final_req
                    .messages
                    .iter()
                    .all(|msg| msg.tool_calls.is_empty()),
                "overflow compaction must have wiped step 7's tool_calls before step 8 retry"
            );
        }
        final_req
            .messages
            .last()
            .and_then(|msg| msg.content.clone())
            .unwrap_or_default()
    };

    let fg_hint = checkpoint_for(
        json!({"command": "echo hi"}),
        ActionResult::succeeded(ToolOutput::full(r#"{"session":"sess-fg"}"#)),
        false,
    )
    .await;
    assert!(
        fg_hint.contains("stop extended local fact-finding"),
        "foreground process_start must still trigger delegation reminder: {fg_hint}"
    );

    let failed_hint = checkpoint_for(
        json!({"command": "agy -p hi", "background": true}),
        ActionResult::failed("denied"),
        false,
    )
    .await;
    assert!(
        failed_hint.contains("stop extended local fact-finding"),
        "failed background process_start must still trigger delegation reminder: {failed_hint}"
    );

    let compacted_bg_hint = checkpoint_for(
        json!({"command": "agy -p hi", "background": true}),
        ActionResult::succeeded(ToolOutput::full(r#"{"session":"sess-bg"}"#)),
        true,
    )
    .await;
    assert!(
        compacted_bg_hint.contains("notify_on_exit"),
        "succeeded background process_start must stay latched across compaction: {compacted_bg_hint}"
    );
    assert!(
        !compacted_bg_hint.contains("stop extended local fact-finding"),
        "compacted run must not re-ask to start a background process: {compacted_bg_hint}"
    );
}

fn calls_reply_plain(tool_calls: Vec<ToolCall>) -> ModelReply {
    ModelReply {
        content: None,
        reasoning: None,
        tool_calls,
        usage: Usage::default(),
        continuation: None,
        web_activities: Vec::new(),
    }
}
