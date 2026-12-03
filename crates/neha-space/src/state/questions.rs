//! How Questions project the card, its answer, and the Run that waits for it.

use neha::record::{
    Author, Event, QUESTION_CARD_KIND, QuestionDecided, QuestionExpired, QuestionRequested,
};

use super::{QuestionView, RunStatus, State};

/// Records a Bot's Question and parks its Run until the acting User answers.
pub(super) fn apply_requested(
    state: &mut State,
    event: &Event,
    data: QuestionRequested,
) -> Result<(), String> {
    let run = state
        .runs
        .get(&data.run)
        .ok_or("a Question must belong to an existing run")?;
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
    if state.questions.contains_key(&data.question) {
        return Err("a Question is recorded once".to_owned());
    }
    let input = serde_json::to_value(&data.input)
        .map_err(|error| format!("a Question's input cannot be encoded: {error}"))?;
    let message = state
        .messages
        .iter()
        .find(|message| message.id == data.message)
        .ok_or("a Question must name its Bot Message")?;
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
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a Question must belong to an existing run")?;
    run.status = RunStatus::Waiting;
    run.question = Some(data.question);
    super::board::apply_run_waiting(state, data.run, true);
    state.questions.insert(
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
    state.follow_run(data.run);
    Ok(())
}

/// Records the acting User's answer and resumes the Run.
pub(super) fn apply_decided(
    state: &mut State,
    event: &Event,
    data: QuestionDecided,
) -> Result<(), String> {
    let question = state
        .questions
        .get(&data.question)
        .ok_or("a decided Question must have been requested")?;
    if !question.pending() {
        return Err("a Question is decided once".to_owned());
    }
    if question.run != data.run {
        return Err("a decided Question must name its run".to_owned());
    }
    let answered = if state.groups.contains_key(&question.chat) {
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
        let answer = state
            .messages
            .iter()
            .find(|message| message.id == answer_id)
            .ok_or("a Question's answer Message must exist")?;
        if answer.chat != question.chat
            || !matches!(answer.author, Author::User(user) if user == data.user)
        {
            return Err(
                "a Question's answer Message belongs to its User and Conversation".to_owned(),
            );
        }
    }
    let run = state
        .runs
        .get(&data.run)
        .ok_or("a decided Question must belong to a run")?;
    if run.status != RunStatus::Waiting || run.question != Some(data.question) {
        return Err("a Question is decided only while its run waits for it".to_owned());
    }
    let question = state.questions.get_mut(&data.question).unwrap();
    question.decision = Some(data.decision);
    question.answer = data.message;
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("a decided Question must belong to a run")?;
    run.question = None;
    run.status = RunStatus::Running;
    super::board::apply_run_waiting(state, data.run, false);
    state.follow_run(data.run);
    Ok(())
}

/// Expires one unattended Question and resumes the Run.
pub(super) fn apply_expired(
    state: &mut State,
    event: &Event,
    data: QuestionExpired,
) -> Result<(), String> {
    let question = state
        .questions
        .get(&data.question)
        .ok_or("an expired Question must have been requested")?;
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
    let run = state
        .runs
        .get(&data.run)
        .ok_or("an expired Question must belong to a run")?;
    if run.status != RunStatus::Waiting || run.question != Some(data.question) {
        return Err("a Question expires only while its run waits for it".to_owned());
    }
    state.questions.get_mut(&data.question).unwrap().expired = true;
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("an expired Question must belong to a run")?;
    run.question = None;
    run.status = RunStatus::Running;
    super::board::apply_run_waiting(state, data.run, false);
    state.follow_run(data.run);
    Ok(())
}
