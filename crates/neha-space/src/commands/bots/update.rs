//! Sharing and updating a Bot: the checked update, the access and grant
//! rules a change must pass, and the plan the update records.

use super::*;
use neha_space_api::responses::BotSharingResult;

/// Changes who else may use a Bot.
///
/// Only the owner changes it. A request that names the access the Bot already
/// has answers without a record, so sharing again is safe to retry.
pub(crate) async fn bot_sharing(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotSharing,
) -> Result<Outcome, ApiError> {
    // Member departure holds this same lock across its roster removal. Keep
    // the named-Member check and the access append on one side of that removal;
    // roles is first in the command plane's lock order.
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A Bot's global access no longer changes Group Grants or ends Group work.
    // The decision lock still orders the read with an Approval answer.
    let _decisions = context.core.locks.approvals().await;
    let _admit = context.core.runs.admit(arguments.bot).await;
    let _gate = context.core.runs.gate(arguments.bot).await;
    let usage = bot_usage_for_caller(context, account.id, arguments.bot).await?;
    let owner_memory_counts = context
        .core
        .store
        .reader()
        .owner_memory_counts(account.id)
        .await
        .map_err(store_error)?;
    let (result, access, changed) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .owned_bot(arguments.bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?
            .clone();
        if state.primary_bot(account.id) == Some(arguments.bot)
            && arguments.access != BotAccess::OwnerOnly
        {
            return Err(ApiError::invalid_argument("Primary Bot cannot be shared"));
        }
        let access = checked_bot_access(&state, bot.owner, arguments.access)?;
        if access != BotAccess::OwnerOnly && crate::model::personal::uses(&state, &bot) {
            return Err(ApiError::invalid_argument(
                "this Bot uses a Personal Model and cannot be shared; switch it to a Space or Deployment Model first",
            ));
        }
        let changed = bot.access != access;
        let mut entry = viewed_bot(
            &state,
            &bot,
            account.id,
            state.primary_bot(account.id),
            usage,
            &owner_memory_counts,
        )?;
        entry.bot.access = access.clone();
        let result = BotSharingResult {
            bot: entry,
            user: account.id,
        };
        let result = serde_json::to_value(result).map_err(json_error)?;
        (result, access, changed)
    };
    if !changed {
        // A repeated share is the same answer, and recording it keeps its
        // command id answered by the record rather than by an empty write.
        context
            .core
            .store
            .record_command_result(command_id, fingerprint, account.id, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let drafts = vec![EventDraft::new(
        EventKind::BotAccessChanged,
        Author::User(account.id),
        json!({"bot": arguments.bot, "access": access}),
    )];
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    // A narrowed sharing answer can take away the access a deferred wake
    // depends on: drop any wake whose acting User can no longer read or drive
    // this Bot in that Conversation so its queue seat releases immediately.
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref)
        && let Ok(state) = context.core.state.read()
    {
        worker.retain_deferred_wakes(|wake| {
            wake.bot_id != arguments.bot
                || (state.reads_conversation(wake.chat_id, wake.acting_user_id)
                    && state.can_act_in_conversation(
                        wake.chat_id,
                        wake.bot_id,
                        wake.acting_user_id,
                    ))
        });
    }
    // A narrowed sharing answer can take away the access one owner's
    // background process depends on. Processes whose owner can no longer act
    // in their Conversation end now; a still-shared owner keeps theirs.
    {
        let cleanup = &context.cleanup;
        let rows = context
            .core
            .store
            .processes()
            .background_processes_for_bot(arguments.bot)
            .await
            .unwrap_or_default();
        let allowed = context.core.state.read().ok().is_some_and(|state| {
            rows.iter().all(|row| {
                state.reads_conversation(row.chat_id, row.acting_user_id)
                    && state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
            })
        });
        if !allowed {
            let revoked: Vec<_> = {
                let Ok(state) = context.core.state.read() else {
                    return Ok(Outcome {
                        committed: appended.events.last().map(|event| event.seq),
                        result,
                        queued: Vec::new(),
                        events: appended.events,
                    });
                };
                rows.into_iter()
                    .filter(|row| {
                        !state.reads_conversation(row.chat_id, row.acting_user_id)
                            || !state.can_act_in_conversation(
                                row.chat_id,
                                row.bot_id,
                                row.acting_user_id,
                            )
                    })
                    .collect()
            };
            cleanup.cascade(revoked).await;
        }
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Grants one invited User access to a Bot as an accepted Space invitation's
/// landing, without narrowing or widening existing access for anyone else.
///
/// Re-checks ownership, Primary Bot, Personal Model, and existing access under
/// the global lock order (`roles` -> `approvals` -> `admit` -> `gate`) so a
/// concurrent delete, unshare, or Personal Model switch fails closed cleanly.
pub(crate) async fn bot_grant_landing(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot_id: Id,
    invitee: Id,
) -> Result<Outcome, ApiError> {
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _decisions = context.core.locks.approvals().await;
    let _admit = context.core.runs.admit(bot_id).await;
    let _gate = context.core.runs.gate(bot_id).await;
    let (next_access, result) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.users.contains_key(&account.id) || !state.users.contains_key(&invitee) {
            return Err(ApiError::not_found("no such User"));
        }
        let bot = state
            .owned_bot(bot_id, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        if bot.owner == invitee {
            (None, json!({"bot": bot_id, "user": account.id}))
        } else {
            if state.primary_bot(account.id) == Some(bot_id)
                || state.manages_space(bot_id, account.id)
            {
                return Err(ApiError::forbidden("Primary Bot cannot be shared"));
            }
            if crate::model::personal::uses(&state, bot) {
                return Err(ApiError::invalid_argument(
                    "this Bot uses a Personal Model and cannot be shared; switch it to a Space or Deployment Model first",
                ));
            }
            match &bot.access {
                BotAccess::Everyone => (None, json!({"bot": bot_id, "user": account.id})),
                BotAccess::Named { users } if users.contains(&invitee) => {
                    (None, json!({"bot": bot_id, "user": account.id}))
                }
                BotAccess::Named { users } => {
                    let mut next = users.clone();
                    next.push(invitee);
                    let next_access =
                        checked_bot_access(&state, bot.owner, BotAccess::Named { users: next })?;
                    let result = json!({
                        "bot": bot_id,
                        "access": next_access,
                        "user": account.id,
                    });
                    (Some(next_access), result)
                }
                BotAccess::OwnerOnly => {
                    let next_access = checked_bot_access(
                        &state,
                        bot.owner,
                        BotAccess::Named {
                            users: vec![invitee],
                        },
                    )?;
                    let result = json!({
                        "bot": bot_id,
                        "access": next_access,
                        "user": account.id,
                    });
                    (Some(next_access), result)
                }
            }
        }
    };
    let Some(next_access) = next_access else {
        // Record the deterministic command id on no-op landings too so a
        // later replay of the same invitation after the Owner narrows access
        // cannot re-grant revoked Bot access.
        context
            .core
            .store
            .record_command_result(command_id, fingerprint, account.id, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let drafts = vec![EventDraft::new(
        EventKind::BotAccessChanged,
        Author::User(account.id),
        json!({"bot": bot_id, "access": next_access}),
    )];
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(crate) async fn bot_update(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: BotUpdate,
) -> Result<Outcome, ApiError> {
    bot_update_inner(
        context,
        account,
        command_id,
        fingerprint,
        update,
        BotCapabilities::default(),
        None,
        false,
    )
    .await
}

/// Updates a Bot and changes the Plugins and Skills it may use in the same
/// atomic append.
#[allow(clippy::too_many_arguments)]
pub(in crate::commands) async fn bot_update_with_capabilities(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: BotUpdate,
    capabilities: BotCapabilities,
    prepared: &mut PreparedCapabilities,
    approved: bool,
) -> Result<Outcome, ApiError> {
    bot_update_inner(
        context,
        account,
        command_id,
        fingerprint,
        update,
        capabilities,
        Some(prepared),
        approved,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn bot_update_inner(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    update: BotUpdate,
    capabilities: BotCapabilities,
    prepared: Option<&mut PreparedCapabilities>,
    approved: bool,
) -> Result<Outcome, ApiError> {
    // A recorded answer belongs to the caller even if the Bot has since been
    // deleted. Replay it before the live ownership check, as the Primary Bot
    // command does; a foreign caller still cannot read another User's result.
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Ownership is checked before field validation so a User who does not own
    // the Bot cannot learn which fields its would-be update names.
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .owned_bot(update.bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
    }
    // A management write holds this lock across its authority check and its
    // append. An update that names a Model waits for it so the two cannot
    // interleave, unless the management tool lent its hold to the context.
    let _management = if update.model.is_some() {
        Some(context.lent.management().await)
    } else {
        None
    };
    // Serialize Model changes with temporary chat link creation/revocation so
    // switching to a Personal Model cannot interleave with minting a new link.
    let _library = if update.model.is_some() || update.reset_model {
        Some(context.lent.library().await)
    } else {
        None
    };
    let checked = check_update(&update)?;
    checked
        .shape
        .refuse_empty_or_multiple_grant_changes(capabilities.is_requested())?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        refuse_computer_access_change(&state, &update, account.id)?;
    }
    // The grant a command adds or removes is applied to the Bot's current
    // access, so two commands that arrive together never lose each other's
    // change. The lock is the one an approval's lasting grant takes, so a
    // decision and an update cannot write the same list twice.
    let _decisions = context.core.locks.approvals().await;
    // A run start snapshots the Bot's access under its admit lock; take the
    // same lock for the read and the event, so the record's order decides
    // whether a starting run keeps an access this command is removing.
    let _admit = context.core.runs.admit(update.bot).await;
    // This update takes no gate; the admit-then-assignments order is the one
    // `Locks::computer_assignments` states, so the final Computer
    // stays stable through the check.
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let usage = bot_usage_for_caller(context, account.id, update.bot).await?;
    let deployment = load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        Some((context.core.identity, account.id)),
    )
    .await;
    let policy = context
        .core
        .store
        .usage()
        .quota_policy()
        .await
        .unwrap_or_default();
    let plan = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        plan_update(
            UpdatePlanEnv {
                context,
                state: &state,
                deployment: deployment.as_ref(),
                policy: &policy,
            },
            account.id,
            &update,
            &checked,
            usage,
        )?
    };
    // Decide whether this update takes access away before the record commits
    // it: a background process started under the old access must not keep
    // running with rights its owner just revoked.
    let narrowed = access_narrowing_target(context, &update);
    let plan_drafts = plan.drafts(update.bot, account.id);
    let mut result = plan.result;
    let mut drafts = Vec::new();
    let mut secret_writes = Vec::new();
    let mut installed_any = false;
    if let Some(prepared) = prepared {
        let applied = apply_bot_capabilities(
            context,
            account,
            update.bot,
            Some(update.bot),
            &capabilities,
            prepared,
            approved,
        )
        .await?;
        installed_any = applied.installed_any;
        drafts.extend(applied.install_drafts);
        secret_writes.extend(applied.secret_writes);
        if prepared.mcp_url.is_some() {
            // This tool returns the server binding, not the Bot's configuration.
            result = applied.result;
            result["user"] = json!(account.id);
        } else if let Some(object) = result.as_object_mut()
            && let Some(fields) = applied.result.as_object()
        {
            for (key, value) in fields {
                object.insert(key.clone(), value.clone());
            }
            object.insert("skills".to_owned(), json!(applied.skills));
            object.insert("mcps".to_owned(), json!(applied.mcps));
        }
        drafts.extend(plan_drafts);
        drafts.extend(applied.component_drafts);
    } else {
        drafts.extend(plan_drafts);
    }
    if drafts.is_empty() {
        // A repeated picture is already the Bot's picture. Record the answer so
        // a retry keeps it without writing an unchanged event.
        context
            .core
            .store
            .record_command_result(command_id, fingerprint.clone(), account.id, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.core.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    if installed_any {
        context.plugins.mcp_tools.invalidate();
    }
    // Switching a Bot onto a Personal Model immediately revokes any active
    // temporary chat link so an external link can never keep pointing at a
    // Personal Model.
    if update.model.is_some() || update.reset_model {
        let uses_personal = context
            .core
            .state
            .read()
            .ok()
            .and_then(|state| {
                state
                    .bots
                    .get(&update.bot)
                    .map(|bot| crate::model::personal::uses(&state, bot))
            })
            .unwrap_or(false);
        if uses_personal {
            let _ = crate::commands::bot_temp_chat_link::delete_temp_chat_link_assets(
                context.files.blobs,
                context.secrets.provider_keys,
                context.delivery.temp_chat,
                update.bot,
                context.core.expiry.clock().now(),
            )
            .await;
        }
    }
    // A narrowed access ends the Bot's background processes on the Computer
    // whose rights changed. Other Computers keep theirs: their access is a
    // different list in the same record.
    if let Some(target) = narrowed {
        let cleanup = &context.cleanup;
        cleanup.bot_on_computer(update.bot, target).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Returns the Computer whose access one update narrows, when it narrows any.
///
/// Only a removal counts: closing full access, dropping a grant, or replacing
/// a list with one that omits a current folder. Adding access leaves running
/// processes alone because their environment only widens.
fn access_narrowing_target(context: &BotsEnv<'_>, update: &BotUpdate) -> Option<Id> {
    if update.full_access != Some(false)
        && update.grants.is_none()
        && update.grant_remove.is_none()
        && update.read_grants.is_none()
        && update.read_grant_remove.is_none()
    {
        return None;
    }
    let state = context.core.state.read().ok()?;
    let bot = state.bots.get(&update.bot)?;
    let target = update.computer.unwrap_or(bot.computer);
    let scoped = bot
        .computer_access
        .get(&target)
        .cloned()
        .unwrap_or_default();
    let style = state
        .computers
        .get(&target)
        .map_or_else(Default::default, |computer| {
            neha_bot::computer_access::computer_path_style(
                computer,
                None,
                context.computers.links.declared_path_style(target),
            )
        });
    let normalized = |grants: &[String]| {
        grants
            .iter()
            .filter_map(|grant| neha::folder::normalize_recorded_for(grant, style).ok())
            .collect::<Vec<_>>()
    };
    let loses = |current: &[String], next: &[String]| {
        let next = normalized(next);
        current.iter().any(|old| {
            !next
                .iter()
                .any(|new| neha::folder::paths_equal(old, new, style))
        })
    };
    let closes_full = update.full_access == Some(false) && scoped.full_access;
    let grants_narrowed = match (&update.grants, &update.grant_remove) {
        (Some(next), _) => loses(&scoped.grants, next),
        (None, Some(_)) => !scoped.grants.is_empty(),
        _ => false,
    };
    let reads_narrowed = match (&update.read_grants, &update.read_grant_remove) {
        (Some(next), _) => loses(&scoped.read_grants, next),
        (None, Some(_)) => !scoped.read_grants.is_empty(),
        _ => false,
    };
    (closes_full || grants_narrowed || reads_narrowed).then_some(target)
}

/// An update whose fields the Space accepts, with the name it trims and the
/// shape of the change it asks for.
struct CheckedUpdate {
    /// The trimmed new name, when the update renames.
    name: Option<String>,
    /// The instructions the update sets, clears, or leaves unchanged.
    instructions: Option<Option<String>>,
    /// The description the update sets, clears, or leaves unchanged.
    description: Option<Option<String>>,
    /// Which parts of the Bot the update changes.
    shape: ChangeShape,
}

/// Which parts of a Bot one update changes.
#[derive(Clone, Copy)]
struct ChangeShape {
    full_access: bool,
    picture: bool,
    /// How many of replace, add, and remove the update names; at most one.
    grant_changes: usize,
    /// The Model or thinking level changes, by choice or by reset.
    selection: bool,
    response_mode: bool,
    renamed: bool,
    instructions: bool,
    description: bool,
}

impl ChangeShape {
    /// Refuses an update that changes nothing, and one that names more than
    /// one grant change at once.
    fn refuse_empty_or_multiple_grant_changes(
        &self,
        capability_change: bool,
    ) -> Result<(), ApiError> {
        if !capability_change
            && !self.full_access
            && !self.picture
            && self.grant_changes == 0
            && !self.selection
            && !self.response_mode
            && !self.renamed
            && !self.instructions
            && !self.description
        {
            return Err(ApiError::invalid_argument("a Bot update needs a change"));
        }
        if self.grant_changes > 1 {
            return Err(ApiError::invalid_argument(
                "a Bot update replaces, adds, or removes grants, not more than one",
            ));
        }
        Ok(())
    }
}

/// Checks and trims the instructions an owner sets on a Bot.
pub(super) fn check_instructions(instructions: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(text) = instructions else {
        return Ok(None);
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Bot's instructions cannot be empty; clear them instead",
        ));
    }
    if text.len() > neha::record::MAX_INSTRUCTIONS_BYTES {
        return Err(ApiError::invalid_argument(format!(
            "a Bot's instructions hold at most {} bytes",
            neha::record::MAX_INSTRUCTIONS_BYTES
        )));
    }
    Ok(Some(text.to_owned()))
}

/// Checks what an update asks for from its fields alone: the owner's answer to
/// full access, the name, and that a reset and a choice are not both named.
fn check_update(update: &BotUpdate) -> Result<CheckedUpdate, ApiError> {
    if let Some(picture) = update.picture {
        picture.validate().map_err(ApiError::invalid_argument)?;
    }
    // Widening access needs the owner's answer at this rule, not just the
    // word "on": a client written before the answer was versioned never sends
    // the version, so it cannot turn full access on. Nothing is recorded.
    if update.full_access == Some(true)
        && update.full_access_consent != Some(FULL_ACCESS_CONSENT_VERSION)
    {
        return Err(ApiError::invalid_argument(format!(
            "turning full access on needs the current answer (version {FULL_ACCESS_CONSENT_VERSION})"
        )));
    }
    // A name is trimmed at the Space, exactly as `bot create` trims one: two
    // clients that send the same name padded differently record one name.
    let name = match update.name.as_deref() {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err(ApiError::invalid_argument("a Bot needs a name"));
            }
            Some(name.to_owned())
        }
        None => None,
    };
    if update.instructions.is_some() && update.clear_instructions {
        return Err(ApiError::invalid_argument(
            "a Bot update sets or clears its instructions, not both",
        ));
    }
    let instructions = if update.clear_instructions {
        Some(None)
    } else if let Some(text) = &update.instructions {
        Some(check_instructions(Some(text.clone()))?)
    } else {
        None
    };
    if update.description.is_some() && update.clear_description {
        return Err(ApiError::invalid_argument(
            "a Bot update sets or clears its description, not both",
        ));
    }
    let description = if update.clear_description {
        Some(None)
    } else if let Some(text) = &update.description {
        Some(crate::commands::check_description(
            Some(text.clone()),
            false,
        )?)
    } else {
        None
    };
    // A reset and a choice answer the same question; taking both would make
    // the result depend on their order, so the Space refuses the request.
    if update.reset_model && update.model.is_some() {
        return Err(ApiError::invalid_argument(
            "a Bot update resets or chooses its Model, not both",
        ));
    }
    if update.reset_thinking && update.thinking.is_some() {
        return Err(ApiError::invalid_argument(
            "a Bot update resets or chooses its thinking level, not both",
        ));
    }
    let shape = ChangeShape {
        full_access: update.full_access.is_some(),
        picture: update.picture.is_some(),
        grant_changes: usize::from(update.grants.is_some())
            + usize::from(update.grant_add.is_some())
            + usize::from(update.grant_remove.is_some())
            + usize::from(update.read_grants.is_some())
            + usize::from(update.read_grant_add.is_some())
            + usize::from(update.read_grant_remove.is_some()),
        selection: update.model.is_some()
            || update.thinking.is_some()
            || update.reset_model
            || update.reset_thinking,
        response_mode: update.response_mode.is_some(),
        renamed: name.is_some(),
        instructions: instructions.is_some(),
        description: description.is_some(),
    };

    Ok(CheckedUpdate {
        name,
        instructions,
        description,
        shape,
    })
}

/// Refuses a file access change for a Bot on a Computer with no file fence.
///
/// A Hosted Computer works only in its Workspace and an SSH Computer runs on a
/// host with no Neha to fence a folder: their owner neither grants it folders
/// nor turns full access on for it. Refuse the update before anything is
/// recorded, so a client written for a Local Computer cannot widen access that
/// does not exist.
fn refuse_computer_access_change(
    state: &State,
    update: &BotUpdate,
    account: Id,
) -> Result<(), ApiError> {
    let bot = state
        .owned_bot(update.bot, account)
        .ok_or_else(|| ApiError::not_found("no such Bot"))?;
    let access_change = update.full_access.is_some()
        || update.grants.is_some()
        || update.grant_add.is_some()
        || update.grant_remove.is_some()
        || update.read_grants.is_some()
        || update.read_grant_add.is_some()
        || update.read_grant_remove.is_some();
    let target = update.computer.unwrap_or(bot.computer);
    let computer = state
        .computers
        .get(&target)
        .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
    if computer.kind != "local" && access_change {
        return Err(ApiError::invalid_argument(
            "file access changes apply only to a Local Computer; a Hosted Computer works only in its working directory, and an SSH Computer serves no granted folders",
        ));
    }
    Ok(())
}

/// What one Bot update will record.
struct BotPlan {
    /// The rename, recorded as its own event.
    renamed: Option<String>,
    /// The `BotUpdated` payload, kept when the update changes more than the
    /// name.
    data: Value,
    /// The Bot as it stands after the update, for the command's result.
    result: Value,
    /// Whether a `BotUpdated` event is owed at all.
    updated: bool,
}

impl BotPlan {
    /// The events the update records: the rename first, then the update.
    fn drafts(&self, bot: Id, account: Id) -> Vec<EventDraft> {
        let mut drafts = Vec::new();
        if let Some(name) = &self.renamed {
            drafts.push(EventDraft::new(
                EventKind::BotRenamed,
                Author::User(account),
                json!({"bot": bot, "name": name}),
            ));
        }
        if self.updated {
            drafts.push(EventDraft::new(
                EventKind::BotUpdated,
                Author::User(account),
                self.data.clone(),
            ));
        }
        drafts
    }
}

/// The record and connection state one update plan reads.
struct UpdatePlanEnv<'a> {
    context: &'a BotsEnv<'a>,
    state: &'a State,
    deployment: Option<&'a DeploymentModelCatalog>,
    policy: &'a neha_record::billing::StoredQuotaPolicy,
}

/// Plans the update against the Bot as the projection holds it now.
///
/// The caller holds the Bot's admit lock and the State lock, so the Computer
/// read here is the one the Bot will finally be on; capability, path style,
/// normalization, and the write all use that one declaration.
fn plan_update(
    env: UpdatePlanEnv<'_>,
    account: Id,
    update: &BotUpdate,
    checked: &CheckedUpdate,
    usage: BotUsage,
) -> Result<BotPlan, ApiError> {
    let UpdatePlanEnv {
        context,
        state,
        deployment,
        policy,
    } = env;
    let mut bot = state
        .owned_bot(update.bot, account)
        .ok_or_else(|| ApiError::not_found("no such Bot"))?
        .clone();
    // An update names one Computer: its Home Computer when absent, or a
    // Computer the owner granted. The fields the command edits are that
    // Computer's, so the Bot's top-level access is re-based on it for the
    // decision and restored before the answer is built.
    let home = bot.computer;
    let target = update.computer.unwrap_or(home);
    if target != home {
        let computer = state
            .computers
            .get(&target)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if computer.owner != account || !state.has_computer_grant(target, bot.id) {
            return Err(ApiError::invalid_argument(
                "the Bot may not act on that Computer",
            ));
        }
    }
    let scoped = bot
        .computer_access
        .get(&target)
        .cloned()
        .unwrap_or_default();
    bot.full_access = scoped.full_access;
    bot.grants = scoped.grants;
    bot.read_grants = scoped.read_grants;
    let computer = state
        .computers
        .get(&target)
        .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
    let access = context
        .computers
        .links
        .access_capabilities(computer.id)
        .unwrap_or_else(|| AccessCapabilities::unsupported_for_workspace(&computer.working_dir));
    let path_style = neha_bot::computer_access::computer_path_style(
        computer,
        None,
        context.computers.links.declared_path_style(computer.id),
    );
    let grant_changes = checked.shape.grant_changes;
    if update.full_access.is_some() || grant_changes > 0 {
        if computer.kind != "local" {
            return Err(ApiError::invalid_argument(
                "file access changes apply only to a Local Computer; a Hosted Computer works only in its working directory, and an SSH Computer serves no granted folders",
            ));
        }
        if update.full_access == Some(true) && !access.full_access {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support full access",
            ));
        }
    }
    let replacement = update
        .grants
        .as_ref()
        .map(|grants| {
            grants
                .iter()
                .map(|grant| checked_grant(grant, path_style))
                .collect::<Result<Vec<String>, ApiError>>()
                .map(|grants| normalized_grants_for(&grants, path_style))
        })
        .transpose()?;
    let add = update
        .grant_add
        .as_deref()
        .map(|grant| checked_grant(grant, path_style))
        .transpose()?;
    let remove = update.grant_remove.clone();
    let widening = replacement.as_ref().is_some_and(|wanted| {
        let current = normalized_grants_for(&bot.grants, path_style);
        wanted.iter().any(|grant| {
            !current
                .iter()
                .any(|old| neha::folder::paths_equal(old, grant, path_style))
        })
    }) || add.is_some();
    if widening && !access.grants {
        return Err(ApiError::invalid_argument(
            "this Local Computer does not support granted folders",
        ));
    }
    let grants = if let Some(grants) = replacement {
        Some(grants)
    } else if let Some(add) = add {
        let mut grants = normalized_grants_for(&bot.grants, path_style);
        if grants
            .iter()
            .any(|grant| neha::folder::paths_equal(grant, &add, path_style))
        {
            return Err(ApiError::invalid_argument(format!(
                "the Bot already has a grant for {add}"
            )));
        }
        grants.push(add);
        grants.sort();
        Some(grants)
    } else if let Some(remove) = remove {
        // Revocation first matches the record exactly. It must remain
        // possible after a Space restart, before the Windows daemon has
        // declared its path style again.
        let position = bot
            .grants
            .iter()
            .position(|grant| grant == &remove)
            .or_else(|| {
                let normalized = checked_grant(&remove, path_style).ok()?;
                bot.grants.iter().position(|grant| {
                    neha::folder::normalize_recorded_for(grant, path_style)
                        .is_ok_and(|old| neha::folder::paths_equal(&old, &normalized, path_style))
                })
            })
            .ok_or_else(|| {
                ApiError::invalid_argument(format!("the Bot has no grant for {remove}"))
            })?;
        let mut grants = bot.grants.clone();
        grants.remove(position);
        Some(grants)
    } else {
        None
    };
    // Read-only grants use the same path checks and normalization as write
    // grants. A folder the Bot may write is already readable, so a read-only
    // grant never names one, and the two lists never share a folder.
    let read_replacement = update
        .read_grants
        .as_ref()
        .map(|grants| {
            grants
                .iter()
                .map(|grant| checked_grant(grant, path_style))
                .collect::<Result<Vec<String>, ApiError>>()
                .map(|grants| normalized_grants_for(&grants, path_style))
        })
        .transpose()?;
    let read_add = update
        .read_grant_add
        .as_deref()
        .map(|grant| checked_grant(grant, path_style))
        .transpose()?;
    let read_remove = update.read_grant_remove.clone();
    let read_widening = read_replacement.as_ref().is_some_and(|wanted| {
        let current = normalized_grants_for(&bot.read_grants, path_style);
        wanted.iter().any(|grant| {
            !current
                .iter()
                .any(|old| neha::folder::paths_equal(old, grant, path_style))
        })
    }) || read_add.is_some();
    if read_widening && !access.grants {
        return Err(ApiError::invalid_argument(
            "this Local Computer does not support granted folders",
        ));
    }
    let read_grants = if let Some(grants) = read_replacement {
        Some(grants)
    } else if let Some(add) = read_add {
        let mut grants = normalized_grants_for(&bot.read_grants, path_style);
        if grants
            .iter()
            .any(|grant| neha::folder::paths_equal(grant, &add, path_style))
        {
            return Err(ApiError::invalid_argument(format!(
                "the Bot already has a read-only grant for {add}"
            )));
        }
        grants.push(add);
        grants.sort();
        Some(grants)
    } else if let Some(remove) = read_remove {
        let position = bot
            .read_grants
            .iter()
            .position(|grant| grant == &remove)
            .or_else(|| {
                let normalized = checked_grant(&remove, path_style).ok()?;
                bot.read_grants.iter().position(|grant| {
                    neha::folder::normalize_recorded_for(grant, path_style)
                        .is_ok_and(|old| neha::folder::paths_equal(&old, &normalized, path_style))
                })
            })
            .ok_or_else(|| {
                ApiError::invalid_argument(format!("the Bot has no read-only grant for {remove}"))
            })?;
        let mut grants = bot.read_grants.clone();
        grants.remove(position);
        Some(grants)
    } else {
        None
    };
    if let Some(grants) = &grants {
        bot.grants = grants.clone();
    }
    if let Some(read_grants) = &read_grants {
        bot.read_grants = read_grants.clone();
    }
    if let Some(conflict) = bot.grants.iter().find(|grant| {
        bot.read_grants
            .iter()
            .any(|read| neha::folder::paths_equal(read, grant, path_style))
    }) {
        return Err(ApiError::invalid_argument(format!(
            "the Bot cannot both write and only read {conflict}"
        )));
    }
    let mut data = json!({"bot": update.bot});
    if let Some(full_access) = update.full_access {
        bot.full_access = full_access;
        data["full_access"] = json!(full_access);
        if full_access {
            // Full access takes the machine user's rights; the record
            // keeps the owner's answer that allowed it, so an older record
            // can never widen access on replay.
            data["full_access_version"] = json!(FULL_ACCESS_CONSENT_VERSION);
        }
    }
    if let Some(grants) = grants {
        data["grants"] = json!(grants);
    }
    if let Some(read_grants) = read_grants {
        data["read_grants"] = json!(read_grants);
    }
    if let Some(picture) = update.picture
        && Some(picture) != bot.picture
    {
        bot.picture = Some(picture);
        data["picture"] = json!(picture);
    }
    if update.reset_model {
        bot.model = None;
        bot.model_name = None;
        data["reset_model"] = json!(true);
    }
    let bot_is_private = state.bot_is_private(&bot);
    let mut model = bot.model;
    if let Some(selected) = update.model {
        let view = resolve_selectable_model(
            state,
            deployment,
            account,
            bot_is_private,
            selected,
            "the selected Model does not exist",
        )?;
        bot.model_name = Some(view.name);
        bot.model = Some(selected);
        model = Some(selected);
        data["model"] = json!(selected);
    }
    if update.reset_thinking {
        bot.thinking = None;
        data["reset_thinking"] = json!(true);
    } else if let Some(level) = update.thinking {
        if let Some(selected) = model
            && let Some(view) = lookup_model_view(state, deployment, selected)
        {
            check_thinking_capability(view, level)?;
        }
        bot.thinking = Some(level);
        data["thinking"] = json!(level);
    } else if update.model.is_some()
        && let Some(level) = bot.thinking
        && let Some(selected) = model
        && let Some(view) = lookup_model_view(state, deployment, selected)
    {
        // Selecting another Model keeps the Bot's own level only when the
        // new Model accepts it.
        check_thinking_capability(view, level)?;
    }
    if let Some(response_mode) = update.response_mode {
        bot.response_mode = response_mode;
        data["response_mode"] = json!(response_mode);
    }
    if let Some(instructions) = &checked.instructions {
        match instructions {
            Some(text) => {
                bot.instructions = Some(text.clone());
                data["instructions"] = json!(text);
            }
            None => {
                bot.instructions = None;
                data["clear_instructions"] = json!(true);
            }
        }
    }
    if let Some(description) = &checked.description {
        match description {
            Some(text) => {
                bot.description = Some(text.clone());
                data["description"] = json!(text);
            }
            None => {
                bot.description = None;
                data["clear_description"] = json!(true);
            }
        }
    }
    let mut renamed = None;
    if let Some(name) = &checked.name {
        bot.name = name.clone();
        renamed = Some(name.clone());
    }
    // A Bot must leave this command in a combination its next run can
    // start with. A reset hands it the Space's default Model, which may not
    // exist, may lose its Provider, or may not call tools; either way the
    // final Model is checked as a run would use it, then the level the Bot
    // keeps is checked against that Model.
    if checked.shape.selection {
        let effective = bot
            .model
            .or_else(|| effective_space_default_model_id(state, policy, deployment));
        if let Some(selected) = effective {
            let view = resolve_selectable_model(
                state,
                deployment,
                account,
                bot_is_private,
                selected,
                "the Bot's Model does not exist",
            )?;
            if let Some(level) = bot.thinking {
                if !view.thinks {
                    return Err(ApiError::invalid_argument(
                        "the Model the Bot would use cannot think, but the Bot keeps its thinking level; reset the thinking level too (--reset-thinking)",
                    ));
                }
                if !view.accepted_thinking().contains(&level) {
                    return Err(ApiError::invalid_argument(
                        "the Model the Bot would use does not accept its thinking level; reset the thinking level too (--reset-thinking)",
                    ));
                }
            }
        }
    }
    // Record which Computer the update changed, and put the Bot's top-level
    // fields back to its Home Computer's entry: a reader that knows only the
    // Home access must not read the granted Computer's grants as its own.
    if target != home {
        bot.computer_access.insert(
            target,
            neha_record::state::ComputerAccess {
                full_access: bot.full_access,
                grants: bot.grants.clone(),
                read_grants: bot.read_grants.clone(),
            },
        );
        let home_access = bot.computer_access.get(&home).cloned().unwrap_or_default();
        bot.full_access = home_access.full_access;
        bot.grants = home_access.grants;
        bot.read_grants = home_access.read_grants;
        data["computer"] = json!(target);
    }
    bot.usage = usage;
    bot.granted_computers = state.granted_computers(bot.id);
    bot.access = bot
        .access
        .clone()
        .normalized(|user| state.users.contains_key(&user));
    let visible_folder = workspace_folder_visible(state, bot.computer);
    let mut result = serde_json::to_value(bot).map_err(json_error)?;
    result["user"] = json!(account);
    if !visible_folder && let Some(object) = result.as_object_mut() {
        object.remove("working_dir");
    }
    let updated = data.as_object().is_some_and(|data| data.len() > 1);
    Ok(BotPlan {
        renamed,
        data,
        result,
        updated,
    })
}
