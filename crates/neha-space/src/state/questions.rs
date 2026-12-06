//! How Questions project the card, its answer, and the Run that waits for it.

use neha::record::{
    Author, Event, QUESTION_CARD_KIND, QuestionDecided, QuestionExpired, QuestionRequested,
};

use super::*;

/// Records a Bot's Question and parks its Run until the acting User answers.
pub(super) fn apply_requested<S>(
    state: &mut S,
    event: &Event,
    data: QuestionRequested,
) -> Result<(), String>
where
    S: StateAccess,
{
    let run = required(
        state.run(&data.run),
        "a Question must belong to an existing run",
    )?;
    if !matches!(run.status, RunStatus::Queued | RunStatus::Running) {
        return Err("a Question belongs to a working run".to_owned());
    }
    if data.bot != run.bot || data.chat != run.chat || data.acting != run.acting {
        return Err("a Question must name its run's Bot, Chat, and User".to_owned());
    }
    if !matches!(event.author, Author::Bot(bot) if bot == data.bot)
        || event.acting != Some(data.acting)
    {
        return Err("a Question is written by its run's Bot".to_owned());
    }
    if present(state.question(&data.question))? {
        return Err("a Question is recorded once".to_owned());
    }
    let input = serde_json::to_value(&data.input)
        .map_err(|error| format!("a Question's input cannot be encoded: {error}"))?;
    let message = required(
        state.message(&data.message),
        "a Question must name its Bot Message",
    )?;
    if message.chat != data.chat
        || !matches!(message.author, Author::Bot(bot) if bot == data.bot)
        || message.acting != Some(data.acting)
        || message.card.as_ref().is_none_or(|card| {
            card.kind != QUESTION_CARD_KIND
                || card.question != Some(data.question)
                || card.input.as_ref() != Some(&input)
        })
    {
        return Err("a Question's Message must carry its Card".to_owned());
    }
    let run = required(
        state.run_mut(&data.run),
        "a Question must belong to an existing run",
    )?;
    run.status = RunStatus::Waiting;
    run.question = Some(data.question);
    super::board::apply_run_waiting(state, data.run, true);
    state.insert_question(
        data.question,
        QuestionView {
            question: data.question,
            message: data.message,
            run: data.run,
            chat: data.chat,
            bot: data.bot,
            acting: data.acting,
            step: data.step,
            index: data.index,
            call: data.call,
            input: data.input,
            decision: None,
            answer: None,
            expired: false,
            closed: false,
            expires_at: data.expires_at,
            seq: event.seq,
        },
    );
    state.follow_run(data.run)?;
    Ok(())
}

/// Records the acting User's answer and resumes the Run.
pub(super) fn apply_decided<S>(
    state: &mut S,
    event: &Event,
    data: QuestionDecided,
) -> Result<(), String>
where
    S: StateAccess,
{
    let question = required(
        state.question(&data.question),
        "a decided Question must have been requested",
    )?
    .clone();
    if !question.pending() {
        return Err("a Question is decided once".to_owned());
    }
    if question.run != data.run {
        return Err("a decided Question must name its run".to_owned());
    }
    let answered = if state.group(&question.chat).is_some() {
        state
            .group_role(question.chat, data.user)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    } else {
        question.acting == data.user
    };
    if !answered
        || event.acting != Some(data.user)
        || !matches!(event.author, Author::User(user) if user == data.user)
    {
        return Err("a Question is answered by its acting User".to_owned());
    }
    if let neha::record::QuestionDecision::Answered {
        option: Some(option),
        ..
    } = &data.decision
        && !question
            .input
            .options
            .as_ref()
            .is_some_and(|options| options.get(*option).is_some())
    {
        return Err("a Question's option answer names one of its options".to_owned());
    }
    if let Some(answer_id) = data.message {
        let answer = required(
            state.message(&answer_id),
            "a Question's answer Message must exist",
        )?;
        if answer.chat != question.chat
            || !matches!(answer.author, Author::User(user) if user == data.user)
        {
            return Err(
                "a Question's answer Message belongs to its User and Conversation".to_owned(),
            );
        }
    }
    let run = required(
        state.run(&data.run),
        "a decided Question must belong to a run",
    )?;
    if run.status != RunStatus::Waiting || run.question != Some(data.question) {
        return Err("a Question is decided only while its run waits for it".to_owned());
    }
    let question = required(
        state.question_mut(&data.question),
        "a decided Question must have been requested",
    )?;
    question.decision = Some(data.decision);
    question.answer = data.message;
    let run = required(
        state.run_mut(&data.run),
        "a decided Question must belong to a run",
    )?;
    run.question = None;
    run.status = RunStatus::Running;
    super::board::apply_run_waiting(state, data.run, false);
    state.follow_run(data.run)?;
    Ok(())
}

/// Expires one unattended Question and resumes the Run.
pub(super) fn apply_expired<S>(
    state: &mut S,
    event: &Event,
    data: QuestionExpired,
) -> Result<(), String>
where
    S: StateAccess,
{
    let question = required(
        state.question(&data.question),
        "an expired Question must have been requested",
    )?
    .clone();
    if !question.pending() {
        return Err("a Question expires only while it is pending".to_owned());
    }
    if question.run != data.run {
        return Err("an expired Question must name its run".to_owned());
    }
    if !matches!(event.author, Author::Bot(bot) if bot == question.bot)
        || event.acting != Some(question.acting)
    {
        return Err("a Question expires as its run's Bot".to_owned());
    }
    let run = required(
        state.run(&data.run),
        "an expired Question must belong to a run",
    )?;
    if run.status != RunStatus::Waiting || run.question != Some(data.question) {
        return Err("a Question expires only while its run waits for it".to_owned());
    }
    required(
        state.question_mut(&data.question),
        "an expired Question must have been requested",
    )?
    .expired = true;
    let run = required(
        state.run_mut(&data.run),
        "an expired Question must belong to a run",
    )?;
    run.question = None;
    run.status = RunStatus::Running;
    super::board::apply_run_waiting(state, data.run, false);
    state.follow_run(data.run)?;
    Ok(())
}

impl State {
    /// Returns a Question by identifier.
    #[must_use]
    pub fn question(&self, question: Id) -> Option<&QuestionView> {
        self.questions.get(&question)
    }

    /// Returns the undecided Question one run waits on.
    #[must_use]
    pub fn pending_question_for(&self, run: Id) -> Option<&QuestionView> {
        self.runs
            .get(&run)
            .and_then(|run| run.question)
            .and_then(|question| {
                self.questions
                    .get(&question)
                    .filter(|question| question.pending())
            })
    }

    /// Returns the Question one run can resume from, answered or expired.
    #[must_use]
    pub fn resumable_question(&self, run: Id) -> Option<&QuestionView> {
        self.questions
            .values()
            .filter(|question| {
                question.run == run
                    && !question.pending()
                    && !self
                        .runs
                        .get(&run)
                        .is_some_and(|run| run.steps.iter().any(|step| step.index == question.step))
            })
            .max_by_key(|question| question.seq)
    }

    /// Returns the exact answer recorded for one Question call.
    #[must_use]
    pub fn question_answer(&self, run: Id, step: u32, call: &str) -> Option<String> {
        self.questions
            .values()
            .find(|question| question.run == run && question.step == step && question.call == call)
            .and_then(|question| match &question.decision {
                Some(QuestionDecision::Answered { text, .. }) => Some(
                    question
                        .answer
                        .and_then(|answer| {
                            self.messages.iter().find(|message| message.id == answer)
                        })
                        .map(|message| self.model_text(message))
                        .unwrap_or_else(|| text.clone()),
                ),
                Some(QuestionDecision::Skipped) => Some("skipped".to_owned()),
                None if question.expired => Some("expired".to_owned()),
                None => None,
            })
    }

    /// Returns every Question of one Conversation in record order, whatever its state.
    ///
    /// A Question is a Bot Message with a Card; the Message keeps the question
    /// and this view keeps what became of it, so a client that opens the
    /// Conversation later renders the Card's outcome.
    #[must_use]
    pub fn questions_in(&self, conversation: Id) -> Vec<&QuestionView> {
        let mut views: Vec<&QuestionView> = self
            .questions
            .values()
            .filter(|question| question.chat == conversation)
            .collect();
        views.sort_by_key(|question| question.seq);
        views
    }
}
