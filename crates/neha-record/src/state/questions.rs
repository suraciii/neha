//! How Questions project the card, its answer, and the Run that waits for it.

use neha::record::{
    Author, Event, QUESTION_CARD_KIND, QuestionDecided, QuestionExpired, QuestionRequested,
};

use super::waits::{self, WaitTransition};
use super::*;

/// Records a Bot's Question and parks its Run until the acting User answers.
pub(super) fn apply_requested<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: QuestionRequested,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = required_run(
        state,
        cold,
        data.run,
        "a Question must belong to an existing run",
    )?;
    if !waits::can_enter_request_status(run.status) {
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
    if state.question(&data.question).is_some() || present(cold.question(&data.question))? {
        return Err("a Question is recorded once".to_owned());
    }
    let input = serde_json::to_value(&data.input)
        .map_err(|error| format!("a Question's input cannot be encoded: {error}"))?;
    let message = required(
        cold.message(data.message, data.chat),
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
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a Question must belong to an existing run",
    )?;
    waits::transition(run, WaitTransition::EnterQuestion(data.question))?;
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
pub(super) fn apply_decided<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: QuestionDecided,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let question = required_question(
        state,
        cold,
        data.question,
        "a decided Question must have been requested",
    )?;
    if !question.pending() {
        return Err("a Question is decided once".to_owned());
    }
    if question.run != data.run {
        return Err("a decided Question must name its run".to_owned());
    }
    // Board questions stay in the originating Thread, like Group questions.
    let answered = if state.is_threaded_container(question.chat) {
        state
            .container_role(question.chat, data.user)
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
    question
        .input
        .validate_decision(&data.decision)
        .map_err(|error| error.to_string())?;
    let mut answer_app_context = None;
    if let Some(answer_id) = data.message {
        let answer = required(
            cold.message(answer_id, question.chat),
            "a Question's answer Message must exist",
        )?;
        if answer.chat != question.chat
            || !matches!(answer.author, Author::User(user) if user == data.user)
        {
            return Err(
                "a Question's answer Message belongs to its User and Conversation".to_owned(),
            );
        }
        if !answer.app_context.is_empty() {
            answer_app_context = Some((answer_id, answer.seq, answer.app_context.clone()));
        }
    }
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a decided Question must belong to a run",
    )?;
    waits::transition(run, WaitTransition::DecideQuestion(data.question))?;
    if let Some((answer_id, seq, context)) = answer_app_context {
        state.insert_run_steer_context((data.run, answer_id), (seq, context));
    }
    let Some(question) = state.question_mut(&data.question) else {
        return Err("a decided Question must have been requested".to_owned());
    };
    question.decision = Some(data.decision);
    question.answer = data.message;
    state.follow_run(data.run)?;
    Ok(())
}

/// Expires one unattended Question and resumes the Run.
pub(super) fn apply_expired<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: QuestionExpired,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let question = required_question(
        state,
        cold,
        data.question,
        "an expired Question must have been requested",
    )?;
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
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "an expired Question must belong to a run",
    )?;
    waits::transition(run, WaitTransition::ExpireQuestion(data.question))?;
    let Some(question) = state.question_mut(&data.question) else {
        return Err("an expired Question must have been requested".to_owned());
    };
    question.expired = true;
    super::board::reclaim_expiry_blocked_task(cold, data.run);
    state.follow_run(data.run)?;
    Ok(())
}

impl State {
    /// Returns whether `account` may answer one Question and whether it is the
    /// direct (L1) responder for it.
    ///
    /// A shared Group or Board Question belongs to its Acting User while that
    /// User can still answer. If the Acting User leaves or loses the right to
    /// answer, every writer who may still answer is promoted to direct so an
    /// orphaned Question never loses its L1 owner.
    #[must_use]
    pub fn question_audience(&self, question: &QuestionView, account: Id) -> QuestionAudience {
        let can_answer = question.pending()
            && self.users.contains_key(&account)
            && self.question_refusal(question, account).is_none();
        if !self.is_threaded_container(question.chat) {
            return QuestionAudience {
                can_answer,
                direct: can_answer && account == question.acting,
            };
        }
        let acting_can = self.users.contains_key(&question.acting)
            && self.question_refusal(question, question.acting).is_none();
        QuestionAudience {
            can_answer,
            direct: can_answer && (account == question.acting || !acting_can),
        }
    }

    /// Returns every User who is a direct (L1) responder for one Question,
    /// using the same authority as [`Self::question_audience`].
    #[must_use]
    pub fn question_direct_recipients(&self, chat: Id, bot: Id, acting: Id) -> Vec<Id> {
        let threaded = self.is_threaded_container(chat);
        let can_answer = |user: Id| -> bool {
            self.users.contains_key(&user)
                && self.reads_conversation(chat, user)
                && self.can_act_in_conversation(chat, bot, user)
        };
        let acting_can = can_answer(acting);
        let direct = |user: Id| -> bool {
            can_answer(user) && (user == acting || (threaded && !acting_can))
        };
        let mut recipients: Vec<Id> = if threaded {
            self.users
                .keys()
                .copied()
                .filter(|user| direct(*user))
                .collect()
        } else {
            [acting].into_iter().filter(|user| direct(*user)).collect()
        };
        recipients.sort_unstable();
        recipients
    }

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

    /// Returns the exact answer recorded for one Question call, resolving an
    /// attached answer Message through `lookup` when Hot Messages are evicted.
    #[must_use]
    pub fn question_answer_with(
        &self,
        run: Id,
        step: u32,
        call: &str,
        lookup: impl FnOnce(Id, Id) -> Option<String>,
    ) -> Option<String> {
        self.questions
            .values()
            .find(|question| question.run == run && question.step == step && question.call == call)
            .and_then(|question| match &question.decision {
                Some(QuestionDecision::Answered { text, .. }) => Some(
                    question
                        .answer
                        .and_then(|answer| lookup(answer, question.chat))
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

/// Why one account may not answer a Question, when it may not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionRefusal {
    /// Refused: the Question is in a Group and the account lacks `Post`.
    Writer,
    /// Refused: the Question is in a Chat and the account is not its acting
    /// User.
    Acting,
    /// Refused: the account cannot reach the Conversation or its Bot.
    Unreachable,
}

impl State {
    /// Returns why one account may not answer a Question, or `None` when it may.
    ///
    /// This is the one authoritative answerability rule: `question_decide`
    /// maps a refusal to the error it has always reported, and the attention
    /// projection filters open Questions with the same answer. A Question in a
    /// Chat belongs to its acting User; a Question in a Group belongs to any
    /// User with `Post` whose Grant still covers the Bot.
    pub fn question_refusal(
        &self,
        question: &QuestionView,
        account: Id,
    ) -> Option<QuestionRefusal> {
        if self.is_threaded_container(question.chat) {
            if !self
                .container_role(question.chat, account)
                .is_some_and(|role| role.includes(GroupRole::Post))
            {
                return Some(QuestionRefusal::Writer);
            }
        } else if question.acting != account {
            return Some(QuestionRefusal::Acting);
        }
        if !self.can_act_in_conversation(question.chat, question.bot, account) {
            return Some(QuestionRefusal::Unreachable);
        }
        None
    }
}

/// The answerability and direct-responsibility of one Question for one viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuestionAudience {
    /// Whether this viewer may answer the Question.
    pub can_answer: bool,
    /// Whether this viewer is the direct (L1) responder for the Question.
    pub direct: bool,
}
