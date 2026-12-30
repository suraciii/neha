//! Automation command and Bot-tool entry points.

use neha::flags::FeatureFlag;
use neha::id::Id;
use neha::record::{AutomationTrigger, AutomationUpdate, GroupRole};
use neha::surface::{
    AutomationCreate, AutomationFire, AutomationWebhookSecretGenerate, AutomationWebhookTest,
};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_bot::automation::{AutomationOps, next_due_text};
use neha_record::state::State;

use neha_space_api::responses::{AutomationRemoveResult, AutomationWebhookSecretResult};

use crate::commands::authority::require_flag;
use crate::commands::webhook::{self, DeliveryStatus, Owner, Refusal};
use crate::commands::{AutomationEnv, Outcome, json_error, read, replay_owned, store_error};
use neha_bot::run::RunLog;

fn ops<'a>(context: &'a AutomationEnv<'a>) -> AutomationOps<'a> {
    AutomationOps {
        store: context.core.store,
        state: context.core.state,
        events: context.delivery.events,
        runs: context.core.runs,
        links: context.links,
        expiry: &context.core.expiry,
        control: context.core.automation,
        // The reset mark lives on the command plane, not in the link table;
        // a raw `ComputerLinks` port hardcodes `computer_resetting` to false.
        // Use the host so a resetting Computer gates the firing.
        server: Some(context.bot_host),
        quota: Some(context.quota),
    }
}

/// Lists the caller's manageable Automation for one Bot, or for every Bot
/// the caller may use.
pub(crate) async fn list(
    context: &AutomationEnv<'_>,
    account: Id,
    bot: Option<Id>,
) -> Result<Outcome, ApiError> {
    let mut work: Vec<neha_record::state::AutomationView> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(bot) = bot
            && state.can_use_bot(bot, account).is_none()
        {
            return Err(ApiError::not_found("no such Bot"));
        }
        let mut work: Vec<_> = state
            .automation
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
        work
    };
    fill_webhook_state(context.secrets.provider_keys, &mut work).await?;
    Outcome::read(work)
}

/// Fills the read-only Webhook fields for the Webhook runs in one list.
async fn fill_webhook_state(
    secrets: &crate::secrets::Secrets,
    work: &mut [neha_record::state::AutomationView],
) -> Result<(), ApiError> {
    for item in work {
        let AutomationTrigger::Webhook(webhook_trigger) = &item.trigger else {
            continue;
        };
        item.webhook_secret_configured = crate::webhook::load_credential(secrets, item.work)
            .await
            .map_err(|_| ApiError::internal("the Webhook credential state is unavailable"))?
            .is_some_and(|credential| {
                credential.credential_auth_mode() == webhook_trigger.auth_mode
            });
        let state = crate::webhook::load_state(secrets, item.work)
            .await
            .map_err(|_| ApiError::internal("the Webhook queue state is unavailable"))?;
        item.webhook_queued_count = state.queued_count();
    }
    Ok(())
}

/// Fills the read-only Webhook fields for one Bot tool list, through the Bot
/// secrets port so the Bot domain never reaches the Space's secret store.
async fn fill_webhook_state_bot(
    secrets: &dyn neha_bot::ports::BotSecrets,
    work: &mut [neha_record::state::AutomationView],
) -> Result<(), ApiError> {
    for item in work {
        let AutomationTrigger::Webhook(webhook_trigger) = &item.trigger else {
            continue;
        };
        item.webhook_secret_configured = match secrets
            .get_named_secret(&crate::webhook::credential_name(item.work))
            .await
            .map_err(|_| ApiError::internal("the Webhook credential state is unavailable"))?
        {
            Some(text) => {
                let credential =
                    serde_json::from_str::<crate::webhook::StoredWebhookCredential>(&text)
                        .map_err(|_| {
                            ApiError::internal("the Webhook credential state is unavailable")
                        })?;
                credential.credential_auth_mode() == webhook_trigger.auth_mode
            }
            None => false,
        };
        let state = secrets
            .get_named_secret(&crate::webhook::state_name(item.work))
            .await
            .map_err(|_| ApiError::internal("the Webhook queue state is unavailable"))?
            .map(|text| {
                serde_json::from_str::<crate::webhook::WebhookState>(&text)
                    .map_err(|_| ApiError::internal("the Webhook queue state is unavailable"))
            })
            .transpose()?;
        item.webhook_queued_count = state.map_or(0, |state| state.queued_count());
    }
    Ok(())
}

/// Enforces the Webhook Labs flag for one Bot tool call.
fn require_webhook_flag_log(log: &RunLog<'_>) -> Result<(), ApiError> {
    if log
        .plane
        .flags
        .is_enabled(FeatureFlag::WebhookTriggers, log.acting)
    {
        Ok(())
    } else {
        Err(
            ApiError::forbidden("this experimental feature is not enabled")
                .with_wire_code("feature_disabled"),
        )
    }
}

/// Enforces the Webhook Labs flag for one command call.
fn require_webhook_flag(context: &AutomationEnv<'_>, account: &Account) -> Result<(), ApiError> {
    require_flag(
        context.core.state,
        &context.plugins.ruleset(context.core.config),
        FeatureFlag::WebhookTriggers,
        account,
    )
}

/// Reads one Automation's trigger under the state lock.
fn previous_trigger(
    context: &AutomationEnv<'_>,
    work: Id,
) -> Result<Option<AutomationTrigger>, ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    Ok(state.automation.get(&work).map(|view| view.trigger.clone()))
}

/// Drops sealed Webhook state after a trigger update when the update can no
/// longer reuse the issued credential and queued deliveries.
///
/// The caller holds the Automation decision lock across the trigger update
/// and this cleanup, so a concurrent update or secret generation cannot
/// interleave with the old-mode cleanup. A same-mode Webhook-to-Webhook update
/// keeps matching state; every other transition clears it synchronously.
async fn cleanup_webhook_after_update_locked(
    context: &AutomationEnv<'_>,
    work: Id,
    previous: Option<&AutomationTrigger>,
    next: &AutomationTrigger,
) {
    let env = webhook::WebhookEnv::from_automation(context);
    let current = context
        .core
        .state
        .read()
        .ok()
        .and_then(|state| state.automation.get(&work).map(|view| view.trigger.clone()));
    if current.as_ref() != Some(next) {
        // A newer transition (or removal) owns the sealed state now.
        return;
    }
    let transition_keeps = !webhook::update_invalidates_webhook(previous, next);
    let credential_matches = match next {
        AutomationTrigger::Webhook(webhook_trigger) => {
            match crate::webhook::load_credential(context.secrets.provider_keys, work).await {
                Ok(Some(credential)) => {
                    credential.credential_auth_mode() == webhook_trigger.auth_mode
                }
                Ok(None) => true,
                Err(_) => false,
            }
        }
        _ => false,
    };
    if !transition_keeps || !credential_matches {
        webhook::discard(&env, work).await;
    }
}

/// Drops sealed Webhook state after an Automation removal while the caller
/// holds the Automation decision lock.
async fn cleanup_webhook_removed_locked(context: &AutomationEnv<'_>, work: Id) {
    let env = webhook::WebhookEnv::from_automation(context);
    webhook::discard(&env, work).await;
}

/// Reads one Automation's trigger through a Bot tool's state projection.
fn trigger_bot(log: &RunLog<'_>, work: Id) -> Option<AutomationTrigger> {
    log.state()
        .read()
        .ok()
        .and_then(|state| state.automation.get(&work).map(|view| view.trigger.clone()))
}

/// Drops sealed Webhook state after a Bot tool trigger update when the update
/// invalidates the old authentication mode or state. The caller holds the
/// Automation decision lock.
async fn cleanup_bot_after_update_locked(
    log: &RunLog<'_>,
    work: Id,
    previous: Option<&AutomationTrigger>,
    next: &AutomationTrigger,
) {
    let current = trigger_bot(log, work);
    if current.as_ref() != Some(next) {
        return;
    }
    let transition_keeps = !webhook::update_invalidates_webhook(previous, next);
    let credential_matches = match next {
        AutomationTrigger::Webhook(webhook_trigger) => match log
            .plane
            .secrets
            .get_named_secret(&crate::webhook::credential_name(work))
            .await
        {
            Ok(Some(text)) => {
                serde_json::from_str::<crate::webhook::StoredWebhookCredential>(&text)
                    .map(|credential| {
                        credential.credential_auth_mode() == webhook_trigger.auth_mode
                    })
                    .unwrap_or(false)
            }
            Ok(None) => true,
            Err(_) => false,
        },
        _ => false,
    };
    if !transition_keeps || !credential_matches {
        let _ = webhook::discard_bot(log.plane.secrets.as_ref(), work).await;
    }
}

/// Drops sealed Webhook state after a Bot tool removes an Automation. The
/// caller holds the Automation decision lock.
async fn cleanup_bot_removed_locked(log: &RunLog<'_>, work: Id) {
    let _ = webhook::discard_bot(log.plane.secrets.as_ref(), work).await;
}

/// Creates Automation for a Bot the caller may use.
pub(crate) async fn create(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    arguments: AutomationCreate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.core.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let resolved_conversation = {
        let state = context
            .core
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
            let chat_cmd = Id::from_deterministic(
                0,
                &[b"automation-create-chat", command.as_uuid().as_bytes()],
            );
            let chat_fp = format!("automation-create-chat:{command}");
            let opened = crate::commands::chats::chat_open(
                context.core,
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
    if matches!(arguments.trigger, AutomationTrigger::Webhook(_)) {
        require_webhook_flag(context, account)?;
    }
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
        .core
        .store
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
        .and_then(|record| record.result)
        .ok_or_else(|| ApiError::internal("the Automation create has no recorded result"))?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Updates Automation for its creator or the Bot owner.
pub(crate) async fn update(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    arguments: AutomationUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.core.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if arguments
        .trigger
        .as_ref()
        .is_some_and(|trigger| matches!(trigger, AutomationTrigger::Webhook(_)))
    {
        require_webhook_flag(context, account)?;
    }
    let work = arguments.work;
    let next_trigger = arguments.trigger.clone();
    {
        let _decision = context.core.automation.lock.lock().await;
        let previous = previous_trigger(context, work)?;
        ops(context)
            .update_locked(account.id, command, fingerprint, arguments)
            .await?;
        if let Some(next_trigger) = next_trigger.as_ref() {
            cleanup_webhook_after_update_locked(context, work, previous.as_ref(), next_trigger)
                .await;
        }
    }
    let result = context
        .core
        .store
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
        .and_then(|record| record.result)
        .ok_or_else(|| ApiError::internal("the Automation update has no recorded result"))?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes Automation for its creator or the Bot owner.
pub(crate) async fn remove(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    work: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.core.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    {
        let _decision = context.core.automation.lock.lock().await;
        ops(context)
            .remove_locked(account.id, command, fingerprint, work)
            .await?;
        cleanup_webhook_removed_locked(context, work).await;
    }
    Outcome::read(AutomationRemoveResult {
        user: account.id,
        work,
        removed: true,
    })
}

/// Runs one occurrence now.
pub(crate) async fn run_now(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    work: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.core.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (creator, bot, is_webhook) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .automation
            .get(&work)
            .ok_or_else(|| ApiError::not_found("no such Automation"))?;
        (
            view.creator,
            view.bot,
            matches!(view.trigger, AutomationTrigger::Webhook(_)),
        )
    };
    if is_webhook {
        require_webhook_flag(context, account)?;
    }
    let bot_owner = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .bots
        .get(&bot)
        .map(|bot| bot.owner);
    for user in std::iter::once(creator).chain(bot_owner) {
        if !crate::commands::plane::member_active(
            context.core.identity,
            context.authority,
            context.core.space_id,
            user,
        )
        .await?
        {
            return Err(ApiError::forbidden(
                "the automation owner is no longer active in this Space",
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

/// Issues or rotates one Webhook Automation's access secret.
///
/// The plaintext secret is returned only in this response and is never
/// recorded in the Record or in a command result snapshot.
pub(crate) async fn webhook_secret_generate(
    context: &AutomationEnv<'_>,
    account: &Account,
    arguments: AutomationWebhookSecretGenerate,
) -> Result<Outcome, ApiError> {
    require_webhook_flag(context, account)?;
    let env = webhook::WebhookEnv::from_automation(context);
    let _decision = context.core.automation.lock.lock().await;
    let work = ops(context).manageable(account.id, arguments.work)?;
    let AutomationTrigger::Webhook(webhook_trigger) = &work.trigger else {
        return Err(ApiError::invalid_argument(
            "the Automation has no Webhook trigger",
        ));
    };
    let auth_mode = webhook_trigger.auth_mode;
    let existing = crate::webhook::load_credential(context.secrets.provider_keys, work.work)
        .await
        .map_err(|_| ApiError::internal("the Webhook credential state is unavailable"))?;
    let existing_matches = existing
        .as_ref()
        .is_some_and(|credential| credential.credential_auth_mode() == auth_mode);
    if existing_matches && !arguments.rotate {
        return Err(ApiError::conflict(
            "the Webhook secret already exists; rotate it instead",
        ));
    }
    if existing.is_some() && !existing_matches {
        // A credential left over from another authentication mode must not
        // keep its queued deliveries alive under the replacement credential.
        webhook::discard(&env, work.work).await;
    }
    let now = context.core.expiry.clock().now();
    let (credential, secret) = crate::webhook::issue_credential(auth_mode, now);
    crate::webhook::save_credential(context.secrets.provider_keys, work.work, &credential)
        .await
        .map_err(|_| ApiError::internal("the Webhook credential could not be stored"))?;
    let endpoint_url = webhook::endpoint_url(
        context.core.deployment,
        context.browser_origin,
        context.external_origin,
        work.work,
    );
    Outcome::read(AutomationWebhookSecretResult {
        secret,
        auth_mode,
        endpoint_url,
    })
}

/// Replays a sample payload through the real Webhook admission path.
pub(crate) async fn webhook_test(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    arguments: AutomationWebhookTest,
) -> Result<Outcome, ApiError> {
    require_webhook_flag(context, account)?;
    if let Some(outcome) = replay_owned(context.core.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let payload = Some(arguments.payload.as_str());
    let content_type = webhook::local_content_type(payload, arguments.content_type.as_deref());
    let key = format!("__test:{command}");
    deliver_locally(
        context,
        account,
        command,
        fingerprint,
        arguments.work,
        payload,
        content_type.as_deref(),
        &key,
    )
    .await
}

/// Fires a Webhook Automation from the authenticated local Session.
pub(crate) async fn fire(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    arguments: AutomationFire,
) -> Result<Outcome, ApiError> {
    require_webhook_flag(context, account)?;
    if let Some(outcome) = replay_owned(context.core.store, command, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let payload = arguments.payload.as_deref();
    let content_type = webhook::local_content_type(payload, arguments.content_type.as_deref());
    let key = arguments
        .idempotency_key
        .unwrap_or_else(|| format!("__fire:{command}"));
    deliver_locally(
        context,
        account,
        command,
        fingerprint,
        arguments.work,
        payload,
        content_type.as_deref(),
        &key,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn deliver_locally(
    context: &AutomationEnv<'_>,
    account: &Account,
    command: Id,
    fingerprint: String,
    work: Id,
    payload: Option<&str>,
    content_type: Option<&str>,
    idempotency_key: &str,
) -> Result<Outcome, ApiError> {
    let view = ops(context).manageable(account.id, work)?;
    if !matches!(view.trigger, AutomationTrigger::Webhook(_)) {
        return Err(ApiError::invalid_argument(
            "the Automation has no Webhook trigger",
        ));
    }
    let webhook_env = webhook::WebhookEnv::from_automation(context);
    let automation_ops = ops(context);
    let admission = webhook::admit(
        &webhook_env,
        &automation_ops,
        work,
        payload,
        content_type,
        Some(idempotency_key),
        Owner::Local {
            command,
            fingerprint: &fingerprint,
            user: account.id,
        },
    )
    .await
    .map_err(Refusal::into_api_error)?;
    let result = webhook::command_result(account.id, work, &admission);
    if admission.status == DeliveryStatus::Accepted {
        // The firing append recorded the same result under this command; a
        // retry reads it back through `replay_owned`.
        let recorded = context
            .core
            .store
            .command(command)
            .await
            .map_err(store_error)?
            .and_then(|record| record.result)
            .unwrap_or(result);
        return Ok(Outcome {
            committed: None,
            result: recorded,
            queued: vec![view.bot],
            events: Vec::new(),
        });
    }
    webhook::record_result(
        context.core.store,
        command,
        &fingerprint,
        account.id,
        &result,
    )
    .await?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Returns recent firings. Source Conversation readers see names, timing, and
/// outcomes; Run status, errors, and outputs remain creator/Bot-owner only.
/// Projected record order is authoritative once every row has its firing
/// sequence; legacy rows fall back to Hot history.
pub(crate) async fn history(
    context: &AutomationEnv<'_>,
    account: Id,
    work: Id,
    limit: Option<usize>,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        readable(&state, account, work)?;
    }
    let limit = limit.unwrap_or(20).clamp(1, 20);
    let projected = context
        .core
        .store
        .reader()
        .automation_history(work, limit)
        .await
        .map_err(store_error)?;
    read(context.core.state, |state| {
        readable(state, account, work)?;
        // Hot State retains no firing history; legacy rows without a firing
        // cursor read as an empty history here.
        let mut history = projected.unwrap_or_default();
        let view = state.automation.get(&work).expect("readable above");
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
fn conceal_quota_detail(firing: &mut neha_record::state::AutomationFireView) {
    if let neha::record::AutomationOutcome::Skipped {
        reason: neha::record::AutomationSkipReason::QuotaExceeded,
        detail,
    } = &mut firing.outcome
    {
        *detail = None;
    }
}

/// The creator, Bot owner, or a reader of the source Conversation may read it.
pub(crate) fn readable(state: &State, account: Id, work: Id) -> Result<(), ApiError> {
    let view = state
        .automation
        .get(&work)
        .ok_or_else(|| ApiError::not_found("no such Automation"))?;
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
        Err(ApiError::not_found("no such Automation"))
    }
}

/// Serves one Automation Bot tool from the run that called it.
pub(crate) async fn tool(
    log: &RunLog<'_>,
    action: Id,
    call: neha_loop::tools::AutomationCall,
) -> Result<Value, ApiError> {
    let plane = log.plane;
    let operations = AutomationOps {
        store: plane.store.as_ref(),
        state: log.state(),
        events: log.events(),
        runs: log.runs(),
        links: log.links(),
        expiry: log.expiry(),
        control: log.automation(),
        server: Some(plane.host.as_ref()),
        quota: Some(plane.quota.as_ref()),
    };
    let command = Id::from_deterministic(0, &[b"automation-tool", action.as_uuid().as_bytes()]);
    let fingerprint = format!("automation-tool:{command}");
    if let Some(record) = log
        .store()
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
    {
        return record
            .result
            .ok_or_else(|| ApiError::internal("the Automation command has no recorded result"));
    }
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
        neha_loop::tools::AutomationCall::Create { name, when, prompt } => {
            if matches!(when, AutomationTrigger::Webhook(_)) {
                require_webhook_flag_log(log)?;
            }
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
        neha_loop::tools::AutomationCall::List => {
            let (mut work, space_paused) = {
                let state = log
                    .state()
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let work: Vec<_> = state
                    .automation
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
                (work, state.automations_paused)
            };
            work.sort_by_key(|work| work.seq);
            fill_webhook_state_bot(log.plane.secrets.as_ref(), &mut work).await?;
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
        neha_loop::tools::AutomationCall::Update(arguments) => {
            if arguments
                .trigger
                .as_ref()
                .is_some_and(|trigger| matches!(trigger, AutomationTrigger::Webhook(_)))
            {
                require_webhook_flag_log(log)?;
            }
            let work = arguments.work;
            let next_trigger = arguments.trigger.clone();
            {
                let _decision = log.automation().lock.lock().await;
                let previous = trigger_bot(log, work);
                operations
                    .update_locked(log.acting, command, fingerprint, arguments)
                    .await?;
                if let Some(next_trigger) = next_trigger.as_ref() {
                    cleanup_bot_after_update_locked(log, work, previous.as_ref(), next_trigger)
                        .await;
                }
            }
        }
        neha_loop::tools::AutomationCall::Pause { work } => {
            let arguments = AutomationUpdate {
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
        neha_loop::tools::AutomationCall::Remove { work } => {
            let _decision = log.automation().lock.lock().await;
            operations
                .remove_locked(log.acting, command, fingerprint, work)
                .await?;
            cleanup_bot_removed_locked(log, work).await;
        }
        neha_loop::tools::AutomationCall::Run { work } => {
            // A Bot tool call can arrive after the creator was frozen; the
            // record must not gain a RunQueued event that the pump will refuse.
            let (creator, bot, is_webhook) = {
                let state = log
                    .state()
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let view = state
                    .automation
                    .get(&work)
                    .ok_or_else(|| ApiError::not_found("no such Automation"))?;
                (
                    view.creator,
                    view.bot,
                    matches!(view.trigger, AutomationTrigger::Webhook(_)),
                )
            };
            if is_webhook {
                require_webhook_flag_log(log)?;
            }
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
                        "the automation owner is no longer active in this Space",
                    ));
                }
            }
            operations
                .run_now(log.acting, command, fingerprint, work)
                .await?;
            // A Watcher Run queues a quiet check without an AutomationFired
            // event or a tick; wake the target Bot's pump here instead of
            // depending on the asynchronous RunQueued broadcast.
            log.runs().enqueue_deps(log.deps, bot);
        }
    }
    log.store()
        .command(command)
        .await
        .map_err(crate::commands::store_error)?
        .and_then(|record| record.result)
        .ok_or_else(|| ApiError::internal("the Automation command has no recorded result"))
}

#[cfg(test)]
mod tests {
    use neha::record::{AutomationOutcome, AutomationSkipReason};
    use neha::time::Timestamp;

    use super::conceal_quota_detail;
    use neha_record::state::AutomationFireView;

    /// The command seam's `AutomationOps` reads the host's real reset mark,
    /// not the raw link adapter's hardcoded `computer_resetting = false`.
    #[tokio::test]
    async fn the_command_automation_seam_uses_the_host_reset_gate() {
        use neha::id::Id;
        use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunStatus};
        use serde_json::json;

        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let superseded = Id::new();
        let now = Timestamp::now();
        let older = Timestamp::from_microseconds(now.as_microseconds() - 60_000_000).unwrap();
        space
            .record(
                Id::new(),
                "automation-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Nightly",
                            "trigger": {"kind": "schedule", "every_seconds": 3600},
                            "prompt": "Check nightly status",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": superseded,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                            "origin": RunOrigin::Automation,
                            "automation": work,
                            "automation_scheduled_at": older,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        space
            .plane
            .runtime
            .lock()
            .expect("the Space runtime")
            .begin_reset(computer);

        let context = space.context();
        super::ops(&context.automation_env())
            .fire(work, now, false, Id::new(), None, None)
            .await
            .expect("the due firing is admitted");

        let stale = space
            .plane
            .store
            .reader()
            .run_by_id(superseded)
            .await
            .expect("the Run reads")
            .expect("the stale Run");
        assert_eq!(
            stale.status,
            RunStatus::Cancelled,
            "a resetting Computer leaves the Bot offline, so the older queued occurrence is superseded"
        );
    }

    #[tokio::test]
    async fn user_automation_commands_record_command_actor_id() {
        use neha::id::Id;
        use neha::record::{
            Author, AutomationSchedule, AutomationTrigger, AutomationUpdate, EventDraft, EventKind,
        };
        use neha::surface::AutomationCreate;
        use serde_json::json;

        use crate::commands::fixtures::{TestSpace, account};

        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "automation-actor-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;

        let context = space.context();
        let create_cmd = Id::new();
        let created = super::create(
            &context.automation_env(),
            &owner,
            create_cmd,
            format!("automation-create:{create_cmd}"),
            AutomationCreate {
                bot,
                conversation: Some(chat),
                name: "Actor check".to_owned(),
                trigger: AutomationTrigger::Schedule(AutomationSchedule {
                    at: None,
                    every_seconds: Some(3600),
                    daily: None,
                    weekly: None,
                    monthly: None,
                    workdays: None,
                }),
                prompt: "Report status.".to_owned(),
                time_zone: Some("UTC".to_owned()),
            },
        )
        .await
        .expect("create succeeds");
        let work: Id = created.result["work"]
            .as_str()
            .expect("work id")
            .parse()
            .expect("valid id");
        assert_eq!(
            space
                .plane
                .store
                .command(create_cmd)
                .await
                .unwrap()
                .unwrap()
                .actor_id,
            Some(owner.id),
            "AutomationCreate must persist commands.actor_id"
        );

        let update_cmd = Id::new();
        super::update(
            &context.automation_env(),
            &owner,
            update_cmd,
            format!("automation-update:{update_cmd}"),
            AutomationUpdate {
                work,
                name: Some("Actor check updated".to_owned()),
                trigger: None,
                prompt: None,
                paused: None,
            },
        )
        .await
        .expect("update succeeds");
        assert_eq!(
            space
                .plane
                .store
                .command(update_cmd)
                .await
                .unwrap()
                .unwrap()
                .actor_id,
            Some(owner.id),
            "AutomationUpdate must persist commands.actor_id"
        );

        let run_cmd = Id::new();
        super::run_now(
            &context.automation_env(),
            &owner,
            run_cmd,
            format!("automation-run:{run_cmd}"),
            work,
        )
        .await
        .expect("run_now succeeds");
        assert_eq!(
            space
                .plane
                .store
                .command(run_cmd)
                .await
                .unwrap()
                .unwrap()
                .actor_id,
            Some(owner.id),
            "AutomationRun must persist commands.actor_id"
        );

        let remove_cmd = Id::new();
        super::remove(
            &context.automation_env(),
            &owner,
            remove_cmd,
            format!("automation-remove:{remove_cmd}"),
            work,
        )
        .await
        .expect("remove succeeds");
        assert_eq!(
            space
                .plane
                .store
                .command(remove_cmd)
                .await
                .unwrap()
                .unwrap()
                .actor_id,
            Some(owner.id),
            "AutomationRemove must persist commands.actor_id"
        );
    }

    #[tokio::test]
    async fn webhook_trigger_updates_and_removals_clean_sealed_state_synchronously() {
        use neha::flags::LabsScope;
        use neha::id::Id;
        use neha::record::{
            Author, AutomationTrigger, AutomationUpdate, AutomationWebhook, EventDraft, EventKind,
            WebhookAuthMode,
        };
        use neha::surface::{AutomationCreate, AutomationWebhookSecretGenerate};
        use neha_record::state::{LabsOverrideRecord, StateCollections};
        use serde_json::json;

        use crate::commands::fixtures::{TestSpace, account};

        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "automation-webhook-cleanup-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        {
            let mut state = space.state.write().unwrap();
            state.insert_labs_override(
                (LabsScope::Space, None, "webhook_triggers".to_owned()),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let context = space.context();
        let env = context.automation_env();
        let created = super::create(
            &env,
            &owner,
            Id::new(),
            "webhook-cleanup-create".to_owned(),
            AutomationCreate {
                bot,
                conversation: Some(chat),
                name: "External event".to_owned(),
                trigger: AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                prompt: "Summarize the event.".to_owned(),
                time_zone: Some("UTC".to_owned()),
            },
        )
        .await
        .expect("create succeeds");
        let work: Id = created.result["work"].as_str().unwrap().parse().unwrap();
        let issued = super::webhook_secret_generate(
            &env,
            &owner,
            AutomationWebhookSecretGenerate {
                work,
                rotate: false,
            },
        )
        .await
        .expect("the first secret is issued");
        assert!(
            issued.result["secret"]
                .as_str()
                .unwrap()
                .starts_with("nht_")
        );
        crate::webhook::save_state(
            &space.plane.secrets,
            work,
            &crate::webhook::WebhookState::default(),
        )
        .await
        .unwrap();
        assert!(
            crate::webhook::has_credential(&space.plane.secrets, work)
                .await
                .unwrap()
        );

        // The command handler itself clears the old mode; no background loop is
        // running in this unit fixture to hide a missing synchronous cleanup.
        super::update(
            &env,
            &owner,
            Id::new(),
            "webhook-cleanup-standard".to_owned(),
            AutomationUpdate {
                work,
                name: None,
                trigger: Some(AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::StandardWebhooks,
                })),
                prompt: None,
                paused: None,
            },
        )
        .await
        .expect("the trigger update succeeds");
        assert!(
            !crate::webhook::has_credential(&space.plane.secrets, work)
                .await
                .unwrap(),
            "a mode change clears the old credential before returning"
        );
        assert!(
            crate::webhook::load_state(&space.plane.secrets, work)
                .await
                .unwrap()
                .is_empty(),
            "a mode change clears the old queue and dedup state"
        );
        let issued = super::webhook_secret_generate(
            &env,
            &owner,
            AutomationWebhookSecretGenerate {
                work,
                rotate: false,
            },
        )
        .await
        .expect("generate after a mode change is not a conflict");
        assert!(
            issued.result["secret"]
                .as_str()
                .unwrap()
                .starts_with("whsec_")
        );

        // A dirty credential from another mode reads as unset and is
        // overwritable even without `rotate`.
        let (dirty, _) = crate::webhook::issue_credential(
            WebhookAuthMode::Bearer,
            neha::time::Timestamp::UNIX_EPOCH,
        );
        crate::webhook::save_credential(&space.plane.secrets, work, &dirty)
            .await
            .unwrap();
        let listed = super::list(&env, owner.id, Some(bot))
            .await
            .expect("list succeeds");
        assert_eq!(
            listed.result[0]["webhook_secret_configured"],
            json!(false),
            "a credential of another mode is not reported as configured"
        );
        let issued = super::webhook_secret_generate(
            &env,
            &owner,
            AutomationWebhookSecretGenerate {
                work,
                rotate: false,
            },
        )
        .await
        .expect("a dirty-mode credential is replaced without rotate");
        assert!(
            issued.result["secret"]
                .as_str()
                .unwrap()
                .starts_with("whsec_")
        );

        crate::webhook::save_state(
            &space.plane.secrets,
            work,
            &crate::webhook::WebhookState::default(),
        )
        .await
        .unwrap();
        super::remove(
            &env,
            &owner,
            Id::new(),
            "webhook-cleanup-remove".to_owned(),
            work,
        )
        .await
        .expect("remove succeeds");
        assert!(
            !crate::webhook::has_credential(&space.plane.secrets, work)
                .await
                .unwrap(),
            "removal clears the credential before returning"
        );
        assert!(
            crate::webhook::load_state(&space.plane.secrets, work)
                .await
                .unwrap()
                .is_empty(),
            "removal clears the sealed Webhook state before returning"
        );
    }

    #[tokio::test]
    async fn webhook_secret_generate_waits_for_the_decision_lock_and_reads_the_new_mode() {
        use std::future::Future;
        use std::task::{Context as TaskContext, Poll};

        use neha::flags::LabsScope;
        use neha::id::Id;
        use neha::record::{
            Author, AutomationTrigger, AutomationUpdate, AutomationWebhook, EventDraft, EventKind,
            WebhookAuthMode,
        };
        use neha::surface::{AutomationCreate, AutomationWebhookSecretGenerate};
        use neha_record::state::{LabsOverrideRecord, StateCollections};
        use serde_json::json;

        use crate::commands::fixtures::{TestSpace, account};

        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "automation-webhook-race-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        {
            let mut state = space.state.write().unwrap();
            state.insert_labs_override(
                (LabsScope::Space, None, "webhook_triggers".to_owned()),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let context = space.context();
        let env = context.automation_env();
        let created = super::create(
            &env,
            &owner,
            Id::new(),
            "webhook-race-create".to_owned(),
            AutomationCreate {
                bot,
                conversation: Some(chat),
                name: "External event".to_owned(),
                trigger: AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                prompt: "Summarize the event.".to_owned(),
                time_zone: Some("UTC".to_owned()),
            },
        )
        .await
        .expect("create succeeds");
        let work: Id = created.result["work"].as_str().unwrap().parse().unwrap();

        let decision = space.plane.automation.lock.lock().await;
        let mut generate = Box::pin(super::webhook_secret_generate(
            &env,
            &owner,
            AutomationWebhookSecretGenerate {
                work,
                rotate: false,
            },
        ));
        let waker = std::task::Waker::noop();
        let mut task = TaskContext::from_waker(waker);
        assert!(
            matches!(generate.as_mut().poll(&mut task), Poll::Pending),
            "generate waits for the Automation decision lock"
        );

        let previous = super::previous_trigger(&env, work).unwrap();
        let next = AutomationTrigger::Webhook(AutomationWebhook {
            auth_mode: WebhookAuthMode::StandardWebhooks,
        });
        space
            .plane
            .automation_ops()
            .update_locked(
                owner.id,
                Id::new(),
                "webhook-race-update".to_owned(),
                AutomationUpdate {
                    work,
                    name: None,
                    trigger: Some(next.clone()),
                    prompt: None,
                    paused: None,
                },
            )
            .await
            .expect("the update commits while generate waits");
        super::cleanup_webhook_after_update_locked(&env, work, previous.as_ref(), &next).await;
        drop(decision);

        let issued = generate
            .await
            .expect("generate succeeds after the update releases the lock");
        let secret = issued.result["secret"].as_str().unwrap();
        assert!(
            secret.starts_with("whsec_"),
            "generate reads the committed Standard Webhooks mode: {secret}"
        );
        let saved = crate::webhook::load_credential(&space.plane.secrets, work)
            .await
            .unwrap()
            .expect("the generated credential is stored");
        assert_eq!(
            saved.credential_auth_mode(),
            WebhookAuthMode::StandardWebhooks
        );

        // The same decision lock guards a removal from a stale generate.
        let removed = super::create(
            &env,
            &owner,
            Id::new(),
            "webhook-race-create-removed".to_owned(),
            AutomationCreate {
                bot,
                conversation: Some(chat),
                name: "External event to remove".to_owned(),
                trigger: AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                prompt: "Summarize the event.".to_owned(),
                time_zone: Some("UTC".to_owned()),
            },
        )
        .await
        .expect("the second create succeeds");
        let removed_work: Id = removed.result["work"].as_str().unwrap().parse().unwrap();
        let decision = space.plane.automation.lock.lock().await;
        let mut generate_removed = Box::pin(super::webhook_secret_generate(
            &env,
            &owner,
            AutomationWebhookSecretGenerate {
                work: removed_work,
                rotate: false,
            },
        ));
        assert!(
            matches!(generate_removed.as_mut().poll(&mut task), Poll::Pending),
            "generate waits for the Automation decision lock before removal"
        );
        space
            .plane
            .automation_ops()
            .remove_locked(
                owner.id,
                Id::new(),
                "webhook-race-remove".to_owned(),
                removed_work,
            )
            .await
            .expect("the removal commits while generate waits");
        drop(decision);
        assert!(
            generate_removed.await.is_err(),
            "generate re-reads the removed Automation and writes no orphan credential"
        );
        assert!(
            !crate::webhook::has_credential(&space.plane.secrets, removed_work)
                .await
                .unwrap(),
            "no orphan credential exists after the raced removal"
        );
    }

    fn firing(outcome: AutomationOutcome) -> AutomationFireView {
        AutomationFireView {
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
        let mut skipped = firing(AutomationOutcome::Skipped {
            reason: AutomationSkipReason::QuotaExceeded,
            detail: Some("$12.34 / $20.00, resets 2026-01-01".to_owned()),
        });
        conceal_quota_detail(&mut skipped);
        assert_eq!(
            skipped.outcome,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::QuotaExceeded,
                detail: None,
            }
        );

        let mut paused = firing(AutomationOutcome::Skipped {
            reason: AutomationSkipReason::Paused,
            detail: Some("the work is paused".to_owned()),
        });
        conceal_quota_detail(&mut paused);
        assert_eq!(
            paused.outcome,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Paused,
                detail: Some("the work is paused".to_owned()),
            },
            "a skip that names no amounts keeps its explanation"
        );
    }
}
