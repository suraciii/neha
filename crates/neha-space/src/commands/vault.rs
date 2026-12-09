//! The Vault commands: a User's entries, a Bot's credential requests, and the
//! listings both read.
//!
//! A Vault value never enters the record: the handlers seal it beside the
//! record and write an event that names only the sealed generation. Shared
//! availability, listing, and delivery rules live in [`crate::vault`].

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{VaultSet, VaultUpdate};
use neha::vault::{
    MAX_ENTRIES as MAX_VAULT_ENTRIES, VaultBots, check_bots, check_hint, check_kind_usable,
    check_label, check_name, check_value, secret_variable,
};
use serde_json::json;

use crate::conversation::drafts::MessageDraft;
use crate::identity::Account;
use crate::server::ApiError;
use crate::state::RunStatus;
use crate::store::VaultValueWrite;

#[cfg(test)]
pub(super) use crate::vault::vault_entry_readable;
pub(super) use crate::vault::{vault_list_json, vault_listing};

use super::{
    CommandContext, Outcome, append, append_with_vault, can_use_bot_or_not_found, known_usage,
    recorded_outcome, replay_owned, store_error,
};

/// Returns the refusal a Vault rule gives, in words a caller reads.
///
/// The validation text is the Model's own tool error, so it never names a
/// value: `check_value` refuses the shape, not the bytes.
fn vault_refusal(error: neha::vault::VaultError) -> ApiError {
    ApiError::invalid_argument(error.to_string())
}

/// Saves one Vault entry for the caller.
///
/// The sealed value and the event that names it commit in one transaction.
pub(super) async fn vault_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: VaultSet,
) -> Result<Outcome, ApiError> {
    // The name, the limit, and the append are one decision: two saves must not
    // both see the same name free or both cross the limit.
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let VaultSet {
        kind,
        name,
        label,
        hint,
        value,
    } = arguments;
    let value = value.into_inner();
    check_kind_usable(kind).map_err(vault_refusal)?;
    check_name(&name).map_err(vault_refusal)?;
    // A secret's name derives the variable its value arrives in; a name that
    // would shadow a reserved variable can never be delivered.
    secret_variable(&name).map_err(vault_refusal)?;
    check_label(&label).map_err(vault_refusal)?;
    check_hint(&hint).map_err(vault_refusal)?;
    check_value(&value).map_err(vault_refusal)?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.vault_count(account.id) >= MAX_VAULT_ENTRIES {
            return Err(ApiError::conflict(
                "the Vault holds its most entries, so remove one first",
            ));
        }
        if state.vault_entry_named(account.id, &name).is_some() {
            return Err(ApiError::invalid_argument(
                "the Vault already holds an entry under that name",
            ));
        }
    };
    let entry = Id::new();
    let sealed = Id::new();
    let ciphertext = context
        .secrets
        .seal_vault_value(entry, account.id, sealed, value.as_str())
        .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
    let draft = EventDraft::new(
        EventKind::VaultSaved,
        Author::User(account.id),
        json!({
            "entry": entry,
            "owner": account.id,
            "kind": kind,
            "name": name,
            "label": label,
            "hint": hint,
            "bots": VaultBots::All,
            "request": null,
            "replaced": null,
            "sealed": sealed,
        }),
    )
    .acting(account.id);
    let result = json!({"entry": entry, "user": account.id});
    let appended = append_with_vault(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![VaultValueWrite::Upsert {
            entry,
            owner: account.id,
            sealed,
            ciphertext,
        }],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one of the caller's Vault entries.
///
/// The entry answers as absent to anyone else, and its stored value is deleted
/// in the same transaction as the removal event.
pub(super) async fn vault_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    entry: Id,
) -> Result<Outcome, ApiError> {
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let entry = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_entry(entry)
            .filter(|view| view.owner == account.id)
            .map(|view| view.entry)
            .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
    };
    let draft = EventDraft::new(
        EventKind::VaultRemoved,
        Author::User(account.id),
        json!({"entry": entry}),
    )
    .acting(account.id);
    let result = json!({"entry": entry, "user": account.id});
    let appended = append_with_vault(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![VaultValueWrite::Delete { entry }],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes what a User reads for one of their Vault entries and which Bots may
/// use it.
///
/// The name and kind identify the entry to tools and its value is sealed in
/// the Space's store, so an edit changes only the metadata the record keeps:
/// the Model learns nothing new, and no value is read or written.
pub(super) async fn vault_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: VaultUpdate,
) -> Result<Outcome, ApiError> {
    // The read, the merge, and the append are one decision: an edit must not
    // race another edit or a removal into a record the projection refuses.
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let VaultUpdate {
        entry,
        label,
        hint,
        bots,
    } = arguments;
    let view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_entry(entry)
            .filter(|view| view.owner == account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
    };
    if label.is_none() && hint.is_none() && bots.is_none() {
        return Err(ApiError::invalid_argument(
            "update a label, a hint, or the Bots",
        ));
    }
    let label = label.unwrap_or(view.label);
    let hint = hint.unwrap_or(view.hint);
    let bots = bots.unwrap_or(view.bots);
    check_label(&label).map_err(vault_refusal)?;
    check_hint(&hint).map_err(vault_refusal)?;
    check_bots(&bots).map_err(vault_refusal)?;
    // A list of Bots that may use the entry must name Bots the Space has:
    // an id that names nothing would grant the entry to nobody and hide the
    // typo until the entry is used.
    if let VaultBots::Chosen(chosen) = &bots {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(missing) = chosen.iter().find(|bot| !state.bots.contains_key(bot)) {
            return Err(ApiError::invalid_argument(format!(
                "no such Bot: {missing}"
            )));
        }
    }
    let draft = EventDraft::new(
        EventKind::VaultUpdated,
        Author::User(account.id),
        json!({
            "entry": view.entry,
            "owner": account.id,
            "label": label,
            "hint": hint,
            "bots": bots,
            "value_replaced": false,
        }),
    );
    let result = json!({"entry": view.entry, "user": account.id});
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Replaces one Vault entry's value with a new sealed generation.
///
/// The row and the record event that names it commit together, so a reader sees
/// either the old value and generation or the new pair, never a mixed pair.
pub(super) async fn vault_replace(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    entry: Id,
    value: String,
) -> Result<Outcome, ApiError> {
    // The read, the write, and the append are one decision: a replacement must
    // not race a removal or another change into a record it cannot replay.
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_entry(entry)
            .filter(|view| view.owner == account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
    };
    // The shape is checked, never the bytes; a refusal never names the value.
    check_value(&value).map_err(vault_refusal)?;
    let sealed = Id::new();
    let ciphertext = context
        .secrets
        .seal_vault_value(entry, account.id, sealed, &value)
        .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
    let draft = EventDraft::new(
        EventKind::VaultUpdated,
        Author::User(account.id),
        json!({
            "entry": entry,
            "owner": account.id,
            "label": view.label,
            "hint": view.hint,
            "bots": view.bots,
            "value_replaced": true,
            "sealed": sealed,
        }),
    );
    let result = json!({"entry": entry, "user": account.id});
    let appended = append_with_vault(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![VaultValueWrite::Upsert {
            entry,
            owner: account.id,
            sealed,
            ciphertext,
        }],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Answers a credential request with a value the Space seals.
///
/// The save is the request's entry: its name, kind, label, and purpose come
/// from the card, and the entry names the request so the projection can resume
/// the run. Only the User the Bot acts for answers, and only once.
pub(super) async fn vault_submit(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    request: Id,
    value: String,
) -> Result<Outcome, ApiError> {
    // The answer, the entry, and the append are one decision: a second answer
    // must conflict instead of saving a second entry.
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let request = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let request = state
            .vault_requests
            .get(&request)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such credential request"))?;
        if request.acting != account.id {
            return Err(ApiError::forbidden(
                "only the User the Bot acts for answers a credential request",
            ));
        }
        // In a Group, Group membership (`Post` + Bot membership) governs the
        // Run rather than direct Bot sharing; in a Chat, direct Bot access
        // still applies.
        let allowed = if state.groups.contains_key(&request.chat) {
            state.can_act_in_conversation(request.chat, request.bot, account.id)
        } else {
            state.can_use_bot(request.bot, account.id).is_some()
        };
        if !allowed {
            return Err(ApiError::not_found("no such credential request"));
        }
        if !request.pending() {
            return Err(ApiError::conflict(
                "the credential request is already answered",
            ));
        }
        if state
            .runs
            .get(&request.run)
            .is_none_or(|run| run.status != RunStatus::Waiting)
        {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        }
        // The card can wait while the owner's Vault changes, so the record's
        // own rules are checked here: a save the projection would refuse must
        // be a conflict, never an event the record cannot replay.
        match request.replace {
            Some(replaced) => {
                let held = state.vault_entry(replaced);
                if !held.is_some_and(|entry| {
                    entry.owner == request.acting && entry.name == request.name
                }) {
                    return Err(ApiError::conflict(
                        "the Vault entry this request replaces changed, so ask for the credential again",
                    ));
                }
            }
            None => {
                // The card can wait while the owner's Vault fills: a save this
                // build would refuse on replay must be a conflict here, before
                // anything is sealed.
                if state.vault_count(request.acting) >= MAX_VAULT_ENTRIES {
                    return Err(ApiError::conflict(
                        "the Vault holds its most entries, so remove one first",
                    ));
                }
                if state
                    .vault_entry_named(request.acting, &request.name)
                    .is_some()
                {
                    return Err(ApiError::conflict(
                        "the Vault holds an entry under this name now, so ask for the credential again",
                    ));
                }
            }
        }
        request
    };
    // The status read above and this answer are one step under the Bot's
    // gate: a stop that ended the run first is seen here, and the answer
    // never resumes a stopped run.
    let _gate = context.runs.gate(request.bot).await;
    let due = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let current = state
            .vault_requests
            .get(&request.request)
            .ok_or_else(|| ApiError::not_found("no such credential request"))?;
        if !current.pending() {
            return Err(ApiError::conflict(
                "the credential request is already answered",
            ));
        }
        let waits = state.runs.get(&request.run).is_some_and(|run| {
            run.status == RunStatus::Waiting && run.vault_request == Some(request.request)
        });
        if !waits {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        }
        crate::expiry::due_request(
            &state,
            &context.expiry,
            crate::state::waits::ExpirableWait::Credential(request.request),
        )
    };
    if let Some(due) = due {
        let result = json!({
            "request": request.request,
            "run": request.run,
            "user": account.id,
            "status": "expired",
        });
        let appended = append(
            context.store,
            context.state,
            command_id,
            fingerprint,
            vec![crate::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![request.bot],
            events: appended.events,
        });
    }
    check_value(&value).map_err(vault_refusal)?;
    // The request is the entry: the record already names it, so the sealed
    // value lands on the identifier the resume path reads.
    let entry = request.request;
    let sealed = Id::new();
    let ciphertext = context
        .secrets
        .seal_vault_value(entry, request.acting, sealed, value.as_str())
        .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
    let draft = EventDraft::new(
        EventKind::VaultSaved,
        Author::User(account.id),
        json!({
            "entry": entry,
            "owner": request.acting,
            "kind": request.kind,
            "name": request.name,
            "label": request.label,
            "hint": request.purpose,
            "bots": VaultBots::Chosen(vec![request.bot]),
            "request": request.request,
            "replaced": request.replace,
            "sealed": sealed,
        }),
    )
    .acting(account.id);
    let result = json!({
        "request": request.request,
        "entry": entry,
        "run": request.run,
        "user": account.id,
    });
    let mut writes = vec![VaultValueWrite::Upsert {
        entry,
        owner: request.acting,
        sealed,
        ciphertext,
    }];
    if let Some(replaced) = request.replace {
        writes.push(VaultValueWrite::Delete { entry: replaced });
    }
    let mut drafts = Vec::new();
    if let Some(task) = crate::commands::task_state_draft_for_run(
        context.store,
        context.state,
        crate::commands::BoardRun {
            bot: request.bot,
            run: request.run,
            acting: request.acting,
        },
        neha::record::TaskState::Claimed,
    )
    .await
    .map_err(store_error)?
    {
        drafts.push(task);
    }
    drafts.push(draft);
    let appended = append_with_vault(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        // The saved entry lets the run continue.
        queued: vec![request.bot],
        events: appended.events,
    })
}

/// Declines a credential request and fails the run that waited on it.
///
/// The decline, the Bot's explanation, and the failed run land in one
/// transaction, like a denied approval: a subscriber sees the answer and the
/// final state in the record's order, and the Bot's queue continues.
pub(super) async fn vault_decline(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    request: Id,
) -> Result<Outcome, ApiError> {
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let request = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_requests
            .get(&request)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such credential request"))?
    };
    if request.acting != account.id {
        return Err(ApiError::forbidden(
            "only the User the Bot acts for answers a credential request",
        ));
    }
    let group = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let group = state.groups.contains_key(&request.chat);
        if group && !state.can_act_in_conversation(request.chat, request.bot, account.id) {
            return Err(ApiError::not_found("no such credential request"));
        }
        group
    };
    if !group {
        // Taking the Bot's access away takes the right to answer for its Run.
        can_use_bot_or_not_found(context, request.bot, account.id)?;
    }
    if !request.pending() {
        return Err(ApiError::conflict(
            "the credential request is already answered",
        ));
    }
    // The status read and the failed end are one step under the Bot's gate: a
    // stop that ended the run first is seen here, and the decline never writes
    // a second end for a stopped run.
    let _gate = context.runs.gate(request.bot).await;
    let (request, run, due) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let request = state
            .vault_requests
            .get(&request.request)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such credential request"))?;
        if !request.pending() {
            return Err(ApiError::conflict(
                "the credential request is already answered",
            ));
        }
        let Some(run) = state.runs.get(&request.run).cloned() else {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        };
        let waits = run.status == RunStatus::Waiting && run.vault_request == Some(request.request);
        if !waits {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        }

        let due = crate::expiry::due_request(
            &state,
            &context.expiry,
            crate::state::waits::ExpirableWait::Credential(request.request),
        );
        (request, run, due)
    };
    if let Some(due) = due {
        let result = json!({
            "request": request.request,
            "run": request.run,
            "user": account.id,
            "status": "expired",
        });
        let appended = append(
            context.store,
            context.state,
            command_id,
            fingerprint,
            vec![crate::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![request.bot],
            events: appended.events,
        });
    }
    let text = "I asked you for a credential and you declined, so I stopped.";
    let reply = Id::new();
    let usage = known_usage(context.state, run.id);
    let mut drafts = vec![
        EventDraft::new(
            EventKind::VaultDeclined,
            Author::User(account.id),
            json!({
                "request": request.request,
                "run": run.id,
                "user": account.id,
            }),
        )
        .acting(account.id),
    ];
    if let Some(task) = crate::commands::task_transition_for_run(
        context.store,
        context.state,
        &run,
        neha::record::TaskState::Failed,
    )
    .await?
    {
        drafts.push(task);
    }
    drafts.push(
        MessageDraft::bot_reply(
            request.bot,
            account.id,
            run.chat,
            reply,
            text.to_owned(),
            run.id,
        )
        .into_draft(),
    );
    drafts.push(
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(request.bot),
            json!({
                "run": run.id,
                "status": RunStatus::Failed,
                "reply": reply,
                "usage": usage,
                "error": text,
            }),
        )
        .acting(account.id),
    );
    let result = json!({
        "request": request.request,
        "run": run.id,
        "user": account.id,
    });
    let confirmation = crate::commands::maybe_settle_legacy_command(
        run.settles_command,
        run.command,
        json!({
            "run": run.id,
            "message": run.message,
            "status": RunStatus::Failed,
            "reply": reply,
            "text": text,
            "usage": usage,
            "error": text,
        }),
    );
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        confirmation,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        // The failed run frees the Bot's queue for the next one.
        queued: vec![request.bot],
        events: appended.events,
    })
}
