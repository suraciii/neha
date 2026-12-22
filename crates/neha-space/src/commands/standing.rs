//! Standing Work command and Bot-tool entry points.

use neha::id::Id;
use neha::record::{GroupRole, StandingWorkUpdate};
use neha::surface::StandingWorkCreate;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_bot::automation::{StandingOps, next_due_text};
use neha_record::state::State;

use crate::commands::{CommandContext, Outcome, json_error, read, replay_owned, store_error};
use neha_bot::run::RunLog;

fn ops<'a>(context: &'a CommandContext<'a>) -> StandingOps<'a> {
    StandingOps {
        store: context.store,
        state: context.state,
        events: context.events,
        runs: context.runs,
        links: context.links,
        expiry: &context.expiry,
        control: context.standing,
        server: None,
        quota: Some(context),
    }
}

/// Lists the caller's manageable Standing Work for one Bot, or for every Bot
/// the caller may use.
pub(crate) fn list(
    context: &CommandContext<'_>,
    account: Id,
    bot: Option<Id>,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        if let Some(bot) = bot
            && state.can_use_bot(bot, account).is_none()
        {
            return Err(ApiError::not_found("no such Bot"));
        }
        let mut work: Vec<_> = state
            .standing_work
            .values()
            .filter(|work| bot.is_none_or(|bot| work.bot == bot))
            .filter(|work| state.can_use_bot(work.bot, account).is_some())
            .filter(|work| {
                work.creator == account
                    || state
                        .bots
                        .get(&work.bot)
                        .is_some_and(|bot| bot.owner == account)
                    || state.owned_chat(work.conversation, account).is_some()
                    || state.reads_group(work.conversation, account).is_some()
            })
            .cloned()
            .map(|mut work| {
                // Manageability belongs to the reader, not the stored row: a
                // Group reader may read the row and change nothing.
                let manages = work.creator == account
                    || state
                        .bots
                        .get(&work.bot)
                        .is_some_and(|bot| bot.owner == account);
                work.can_manage = manages.then_some(true);
                neha_record::state::schedule::fill_workday_calendar_known(&mut work);
                work
            })
            .collect();
        work.sort_by_key(|work| work.seq);
        serde_json::to_value(work).map_err(json_error)
    })
}

/// Creates Standing Work for a Bot the caller may use.
pub(crate) async fn create(
    context: &CommandContext<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    arguments: StandingWorkCreate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let resolved_conversation = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.can_use_bot(arguments.bot, account.id).is_none() {
            return Err(ApiError::not_found("no such Bot"));
        }
        match arguments.conversation {
            Some(conversation) => {
                if state
                    .owned_chat(conversation, account.id)
                    .is_some_and(|chat| chat.bot == arguments.bot)
                {
                    Some(conversation)
                } else if state.reads_group(conversation, account.id).is_some() {
                    if !state
                        .group_role(conversation, account.id)
                        .is_some_and(|role| role.includes(GroupRole::Post))
                    {
                        return Err(ApiError::forbidden("you cannot post to that Group"));
                    }
                    if !state
                        .bot_role(conversation, arguments.bot)
                        .is_some_and(|role| role.includes(GroupRole::Post))
                    {
                        return Err(ApiError::invalid_argument(
                            "that Bot cannot post to the chosen Group",
                        ));
                    }
                    Some(conversation)
                } else {
                    return Err(ApiError::not_found("no such Conversation"));
                }
            }
            None => state
                .chats
                .values()
                .find(|chat| chat.owner == account.id && chat.bot == arguments.bot)
                .map(|chat| chat.id),
        }
    };

    let conversation = match resolved_conversation {
        Some(conversation) => conversation,
        None => {
            let chat_cmd =
                Id::from_deterministic(0, &[b"standing-create-chat", command.as_uuid().as_bytes()]);
            let chat_fp = format!("standing-create-chat:{command}");
            let opened = crate::commands::chats::chat_open(
                context,
                account,
                chat_cmd,
                chat_fp,
                arguments.bot,
            )
            .await?;
            opened
                .result
                .get("chat")
                .and_then(|chat| chat.get("id"))
                .and_then(Value::as_str)
                .and_then(|raw| raw.parse::<Id>().ok())
                .ok_or_else(|| ApiError::internal("opened Chat had no identifier"))?
        }
    };

    let time_zone = arguments.time_zone.unwrap_or_else(|| "UTC".to_owned());
    ops(context)
        .create(
            command,
            fingerprint,
            arguments.bot,
            conversation,
            account.id,
            arguments.name,
            arguments.trigger,
            arguments.prompt,
            time_zone,
        )
        .await?;
    let result = context
        .store
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
        .and_then(|record| record.result)
        .ok_or_else(|| ApiError::internal("the Standing Work create has no recorded result"))?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Updates Standing Work for its creator or the Bot owner.
pub(crate) async fn update(
    context: &CommandContext<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    arguments: StandingWorkUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    ops(context)
        .update(account.id, command, fingerprint, arguments)
        .await?;
    let result = context
        .store
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
        .and_then(|record| record.result)
        .ok_or_else(|| ApiError::internal("the Standing Work update has no recorded result"))?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes Standing Work for its creator or the Bot owner.
pub(crate) async fn remove(
    context: &CommandContext<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    work: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    ops(context)
        .remove(account.id, command, fingerprint, work)
        .await?;
    Ok(Outcome {
        committed: None,
        result: json!({"user": account.id, "work": work, "removed": true}),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Runs one occurrence now.
pub(crate) async fn run_now(
    context: &CommandContext<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    work: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (creator, bot) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .standing_work
            .get(&work)
            .ok_or_else(|| ApiError::not_found("no such Standing Work"))?;
        (view.creator, view.bot)
    };
    let bot_owner = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .bots
        .get(&bot)
        .map(|bot| bot.owner);
    for user in std::iter::once(creator).chain(bot_owner) {
        if !crate::commands::plane::member_active(
            context.identity,
            context.authority,
            context.space_id,
            user,
        )
        .await?
        {
            return Err(ApiError::forbidden(
                "the standing work owner is no longer active in this Space",
            ));
        }
    }
    let mut result = ops(context)
        .run_now(account.id, command, fingerprint, work)
        .await?;
    result["user"] = json!(account.id);
    Ok(Outcome {
        committed: None,
        result,
        queued: vec![bot],
        events: Vec::new(),
    })
}

/// Returns recent firings. Source Conversation readers see names, timing, and
/// outcomes; Run status, errors, and outputs remain creator/Bot-owner only.
/// Projected record order is authoritative once every row has its firing
/// sequence; legacy rows fall back to Hot history.
pub(crate) async fn history(
    context: &CommandContext<'_>,
    account: Id,
    work: Id,
    limit: Option<usize>,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        readable(&state, account, work)?;
    }
    let limit = limit.unwrap_or(20).clamp(1, 20);
    let projected = context
        .store
        .reader()
        .standing_history(work, limit)
        .await
        .map_err(store_error)?;
    read(context.state, |state| {
        readable(state, account, work)?;
        // Hot State retains no firing history; legacy rows without a firing
        // cursor read as an empty history here.
        let mut history = projected.unwrap_or_default();
        let view = state.standing_work.get(&work).expect("readable above");
        if account != view.creator
            && state
                .bots
                .get(&view.bot)
                .is_none_or(|bot| bot.owner != account)
        {
            for firing in &mut history {
                firing.run_status = None;
                firing.run_error = None;
                conceal_quota_detail(firing);
            }
        }
        serde_json::to_value(history).map_err(json_error)
    })
}

/// Drops the monthly amounts a quota skip names.
///
/// A skipped occurrence's detail can carry the creator's Model spend or the
/// Computer owner's monthly amounts. Only the creator and the Bot's owner may
/// read them, so another reader keeps the outcome and loses the detail.
fn conceal_quota_detail(firing: &mut neha_record::state::StandingWorkFireView) {
    if let neha::record::StandingOutcome::Skipped {
        reason: neha::record::StandingSkipReason::QuotaExceeded,
        detail,
    } = &mut firing.outcome
    {
        *detail = None;
    }
}

/// The creator, Bot owner, or a reader of the source Conversation may read it.
pub(crate) fn readable(state: &State, account: Id, work: Id) -> Result<(), ApiError> {
    let view = state
        .standing_work
        .get(&work)
        .ok_or_else(|| ApiError::not_found("no such Standing Work"))?;
    if view.creator == account
        || state
            .bots
            .get(&view.bot)
            .is_some_and(|bot| bot.owner == account)
        || state.owned_chat(view.conversation, account).is_some()
        || state.reads_group(view.conversation, account).is_some()
    {
        Ok(())
    } else {
        Err(ApiError::not_found("no such Standing Work"))
    }
}

/// Serves one Standing Work Bot tool from the run that called it.
pub(crate) async fn tool(
    log: &RunLog<'_>,
    action: Id,
    call: neha_loop::tools::StandingWorkCall,
) -> Result<Value, ApiError> {
    let plane = log.plane;
    let operations = StandingOps {
        store: plane.store.as_ref(),
        state: log.state(),
        events: log.events(),
        runs: log.runs(),
        links: log.links(),
        expiry: log.expiry(),
        control: log.standing(),
        server: None,
        quota: Some(plane.quota.as_ref()),
    };
    let command = Id::from_deterministic(0, &[b"standing-tool", action.as_uuid().as_bytes()]);
    let fingerprint = format!("standing-tool:{command}");
    if let Some(record) = log
        .store()
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
    {
        return record
            .result
            .ok_or_else(|| ApiError::internal("the Standing Work command has no recorded result"));
    }
    // A write admits before it reads what it will change; the dispatched
    // action already checked the acting Member. Listing is a read.
    log.admit_write(
        !matches!(&call, neha_loop::tools::StandingWorkCall::List),
        false,
    )
    .await
    .map_err(ApiError::from)?;
    let (bot, conversation, time_zone) = {
        let state = log
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let run = state
            .runs
            .get(&log.run)
            .ok_or_else(|| ApiError::internal("the run is gone"))?;
        (
            run.bot,
            run.chat,
            run.session_time_zone
                .clone()
                .unwrap_or_else(|| "UTC".to_owned()),
        )
    };
    match call {
        neha_loop::tools::StandingWorkCall::Create { name, when, prompt } => {
            operations
                .create(
                    command,
                    fingerprint,
                    bot,
                    conversation,
                    log.acting,
                    name,
                    when,
                    prompt,
                    time_zone,
                )
                .await?;
        }
        neha_loop::tools::StandingWorkCall::List => {
            let (mut work, space_paused) = {
                let state = log
                    .state()
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let work: Vec<_> = state
                    .standing_work
                    .values()
                    .filter(|work| work.bot == bot)
                    .filter(|work| {
                        work.creator == log.acting
                            || state
                                .bots
                                .get(&work.bot)
                                .is_some_and(|bot| bot.owner == log.acting)
                            || state.owned_chat(work.conversation, log.acting).is_some()
                            || state.reads_group(work.conversation, log.acting).is_some()
                    })
                    .cloned()
                    .map(|mut work| {
                        neha_record::state::schedule::fill_workday_calendar_known(&mut work);
                        work
                    })
                    .collect();
                (work, state.standing_work_paused)
            };
            work.sort_by_key(|work| work.seq);
            let mut values = Vec::with_capacity(work.len());
            for work in work {
                let next_text = if space_paused {
                    None
                } else {
                    next_due_text(work.next_due, &work.time_zone)
                };
                let mut value = serde_json::to_value(&work).map_err(json_error)?;
                if let Some(next_text) = next_text {
                    value["next_due_text"] = json!(next_text);
                }
                values.push(value);
            }
            let mut result = json!({"work": values});
            if space_paused {
                result["space_paused"] = json!(true);
            }
            return Ok(result);
        }
        neha_loop::tools::StandingWorkCall::Update(arguments) => {
            operations
                .update(log.acting, command, fingerprint, arguments)
                .await?;
        }
        neha_loop::tools::StandingWorkCall::Pause { work } => {
            let arguments = StandingWorkUpdate {
                work,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(true),
            };
            operations
                .update(log.acting, command, fingerprint, arguments)
                .await?;
        }
        neha_loop::tools::StandingWorkCall::Remove { work } => {
            operations
                .remove(log.acting, command, fingerprint, work)
                .await?;
        }
        neha_loop::tools::StandingWorkCall::Run { work } => {
            // A Bot tool call can arrive after the creator was frozen; the
            // record must not gain a RunQueued event that the pump will refuse.
            let (creator, bot) = {
                let state = log
                    .state()
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let view = state
                    .standing_work
                    .get(&work)
                    .ok_or_else(|| ApiError::not_found("no such Standing Work"))?;
                (view.creator, view.bot)
            };
            let owner = log
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?
                .bots
                .get(&bot)
                .map(|bot| bot.owner);
            for user in std::iter::once(creator).chain(owner) {
                if !log
                    .host()
                    .delegated_member_active(user)
                    .await
                    .map_err(ApiError::from)?
                {
                    return Err(ApiError::forbidden(
                        "the standing work owner is no longer active in this Space",
                    ));
                }
            }
            operations
                .run_now(log.acting, command, fingerprint, work)
                .await?;
        }
    }
    log.store()
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
        .and_then(|record| record.result)
        .ok_or_else(|| ApiError::internal("the Standing Work command has no recorded result"))
}

#[cfg(test)]
mod tests {
    use neha::record::{StandingOutcome, StandingSkipReason};
    use neha::time::Timestamp;

    use super::conceal_quota_detail;
    use neha_record::state::StandingWorkFireView;

    fn firing(outcome: StandingOutcome) -> StandingWorkFireView {
        StandingWorkFireView {
            scheduled_at: Timestamp::UNIX_EPOCH,
            fired_at: Timestamp::UNIX_EPOCH,
            outcome,
            run_status: None,
            run_error: None,
        }
    }

    /// A reader who is neither the creator nor the Bot's owner keeps the
    /// outcome but never the amounts a quota skip named.
    #[test]
    fn a_quota_skip_loses_its_amounts_for_another_reader() {
        let mut skipped = firing(StandingOutcome::Skipped {
            reason: StandingSkipReason::QuotaExceeded,
            detail: Some("$12.34 / $20.00, resets 2026-01-01".to_owned()),
        });
        conceal_quota_detail(&mut skipped);
        assert_eq!(
            skipped.outcome,
            StandingOutcome::Skipped {
                reason: StandingSkipReason::QuotaExceeded,
                detail: None,
            }
        );

        let mut paused = firing(StandingOutcome::Skipped {
            reason: StandingSkipReason::Paused,
            detail: Some("the work is paused".to_owned()),
        });
        conceal_quota_detail(&mut paused);
        assert_eq!(
            paused.outcome,
            StandingOutcome::Skipped {
                reason: StandingSkipReason::Paused,
                detail: Some("the work is paused".to_owned()),
            },
            "a skip that names no amounts keeps its explanation"
        );
    }
}
