//! Answers one approval and records its consequences.

use super::*;
use neha::record::{ApprovalScope, RunOrigin};
use neha_record::state::{ApprovalRefusal, ApprovalView};
use neha_space_api::responses::{ApprovalDecisionResult, ApprovalDecisionStatus};

/// Answers an approval the acting User is shown.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn approval_decide(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    approval: Id,
    allow: bool,
    lasting: bool,
    outgoing_draft: Option<neha::record::OutgoingDraftValues>,
) -> Result<Outcome, ApiError> {
    // One answer per approval even when two clients answer at once.
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let projected = context
        .core
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Approval"))?;
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.bots.contains_key(&projected.bot)
            || neha_record::state::StateAccess::container_kind(&*state, projected.chat).is_none()
        {
            return Err(ApiError::not_found("no such Approval"));
        }
        projected
    };
    // A solo-owner Chat or Group/Board carries the same trust as a private
    // Chat, so its owner may answer with a lasting rule. A shared container
    // keeps one-time answers, except for the machine owner's per-application
    // grant and "all my Bots" first-use answer; `check_answer_shape` below is
    // what admits those machine-level exceptions.
    let first_use_computer = first_use_consent_computer(&view);
    let (group, solo, computer_owner) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            answerable_group(&state, &view, account.id)?,
            neha_record::state::StateAccess::is_solo_owner_container(
                &*state, view.chat, account.id,
            ) && view.acting == account.id,
            state
                .computers
                .get(&first_use_computer)
                .map(|view| view.owner),
        )
    };
    let machine_all = computer_owner == Some(account.id)
        && matches!(
            view.reason,
            ApprovalReason::FirstUseLocal
                | ApprovalReason::AppAccess
                | ApprovalReason::AppForeground
        );
    if lasting && !solo && !machine_all {
        return Err(ApiError::invalid_argument(
            "a Group Approval cannot make a lasting rule",
        ));
    }
    let _group = if group {
        Some(context.core.locks.groups().lock_many(&[view.chat]).await)
    } else {
        None
    };
    // A Chat keeps its one User's Bot Access; a Group answers under its
    // Grants, and the Bot's own access is checked when it joins.
    if !group {
        // Taking the Bot's access away takes the right to answer what it
        // waits for, even a card the record still lists in that Chat.
        can_use_bot_or_not_found(context.core.state, view.bot, account.id)?;
    }
    refuse_non_owner_grant(context, &view, account.id, lasting)?;
    if view.decided.is_some() || view.expired {
        return Err(ApiError::invalid_argument(
            "the approval is already decided",
        ));
    }
    // Only an answer that can still land reaches the lasting policy: a
    // caller who cannot see the card, or a card already answered, learns
    // nothing about it.
    refuse_scoped_management_lasting(context, &view, lasting)?;
    let update_computer = update_card_computer(&view);
    refuse_update_card_from_non_owner(context, &view, update_computer, account.id)?;
    if lasting && view.reason == ApprovalReason::Review {
        return Err(ApiError::invalid_argument(
            "an Auto review card only allows this one time",
        ));
    }
    if lasting && view.reason == ApprovalReason::CrossComputerPivot {
        return Err(ApiError::invalid_argument(
            "a cross-computer card only allows this one time",
        ));
    }
    refuse_permission_lasting(&view, lasting)?;
    if view.outgoing_draft.is_none() && outgoing_draft.is_some() {
        return Err(ApiError::invalid_argument(
            "this approval carries no outgoing draft",
        ));
    }
    if outgoing_draft.is_some() && (!allow || lasting) {
        return Err(ApiError::invalid_argument(
            "an outgoing draft can only be sent immediately, not denied or made lasting",
        ));
    }
    if lasting && view.outgoing_draft.is_some() {
        return Err(ApiError::invalid_argument(
            "an outgoing draft can only be sent one time",
        ));
    }
    // Folder Grants no longer exist. A pending pre-upgrade Grant or ReadGrant
    // card must still resolve against a daemon that reports no grant support:
    // its lasting answer degrades to a one-time allow, the action runs
    // natively, and no grant event is written. The record keeps the card and
    // its replayed decision.
    let mut lasting = lasting;
    if lasting
        && matches!(
            view.reason,
            ApprovalReason::Grant | ApprovalReason::ReadGrant
        )
        && context
            .computers
            .links
            .access_capabilities(view.computer)
            .is_none_or(|access| !access.grants)
    {
        lasting = false;
    }
    check_answer_shape(&view, account.id, computer_owner, allow, lasting)?;
    if lasting && app_grant_scope(&view)?.is_some() {
        let writable = context
            .core
            .store
            .computer_app_policy_writable()
            .await
            .map_err(store_error)?;
        if !writable {
            return Err(ApiError::unavailable(
                "application grants require all Space readers to be upgraded first",
            ));
        }
    }

    // The read of the Bot's grants and the events this answer writes must not
    // interleave with a run start's read and start event: hold the Bot's admit
    // lock in the same order a Bot update takes it.
    let _admit = context.core.runs.admit(view.bot).await;
    // A per-Bot admit lock serializes the chains for one Bot; after it, take
    // the Bot's gate before Computer assignments (see
    // `Locks::computer_assignments`). The gate orders a stop before
    // this answer; assignments then keep the Bot's final Computer stable below
    // a resumed run.
    let _gate = context.core.runs.gate(view.bot).await;
    let _assignment = context.core.locks.computer_assignments().await;
    let current_approval = context
        .core
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .map_err(store_error)?;
    let due = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        revalidate_under_locks(
            &state,
            &view,
            current_approval.as_ref(),
            approval,
            account.id,
        )?;
        refuse_stale_ssh_lasting(&state, &view, lasting)?;
        neha_bot::expiry::due_request_with(
            &state,
            &context.core.expiry,
            neha_record::state::waits::ExpirableWait::Approval(approval),
            current_approval.as_ref(),
            None,
        )
    };
    if let Some(due) = due {
        return record_expiry(
            context,
            command_id,
            fingerprint,
            approval,
            &view,
            account.id,
            due,
        )
        .await;
    }

    // A lasting answer records the derived rule in the same transaction, and
    // the decision names it.
    let lasting_grant = if lasting && view.reason == ApprovalReason::Grant {
        view.grant_folder.clone()
    } else {
        None
    };
    let lasting_read_grant = if lasting && view.reason == ApprovalReason::ReadGrant {
        view.read_grant_folder.clone()
    } else {
        None
    };
    let path_style = view.path_style.unwrap_or_default();
    check_lasting_grant(
        context,
        &view,
        lasting,
        lasting_grant.as_deref(),
        lasting_read_grant.as_deref(),
        path_style,
    )?;
    // A lasting answer to the first screen use covers the whole screen
    // family, so it writes one Allow rule per screen tool it does not already
    // cover. Every other lasting answer writes one rule, and the decision
    // names it.
    let screen_rules: Option<Vec<(Id, Option<&'static str>)>> = if lasting
        && matches!(
            view.reason,
            ApprovalReason::FirstScreenUse | ApprovalReason::FirstAppControl
        ) {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        Some(screen_answer_rules(
            &state,
            view.bot,
            view.acting,
            (view.reason == ApprovalReason::FirstAppControl).then_some(view.computer),
        ))
    } else {
        None
    };
    // A Local first-use answer records its consent in the projection of the
    // decision itself; it writes no lasting rule.
    let lasting_rule = if lasting
        && !matches!(
            view.reason,
            ApprovalReason::Grant
                | ApprovalReason::ReadGrant
                | ApprovalReason::FirstUseLocal
                | ApprovalReason::CrossComputerPivot
                | ApprovalReason::ComputerPermission
                | ApprovalReason::AppAccess
                | ApprovalReason::AppForeground
        )
        && screen_rules.is_none()
        && update_computer.is_none()
    {
        Some(Id::new())
    } else {
        None
    };
    let final_draft: Option<neha::record::OutgoingDraftValues> = if allow {
        match (&view.outgoing_draft, outgoing_draft) {
            (Some(original), Some(edited)) => {
                let mut edited = original.normalized_edited(edited);
                edited.subject = edited
                    .subject
                    .and_then(|subject| (!subject.trim().is_empty()).then_some(subject));
                edited
                    .validate_for_binding(original.kind, original.binding.maps("to"))
                    .map_err(ApiError::invalid_argument)?;
                let effective =
                    neha::record::apply_outgoing_draft_override(&view.arguments, original, &edited)
                        .map_err(ApiError::invalid_argument)?;
                if view.server.is_none() {
                    neha_loop::tools::parse(&view.tool, &effective.to_string())
                        .map_err(ApiError::invalid_argument)?;
                }
                Some(edited)
            }
            (Some(original), None) => Some(original.values.clone()),
            (None, _) => None,
        }
    } else {
        None
    };
    let (run, external_taint) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let run = state.runs.get(&view.run).cloned();
        let external = run
            .as_ref()
            .and_then(|run| neha_bot::run::auto_review::known_run_external_tainted(&state, run));
        (run, external)
    };
    // Version 3 marks a first-use answer whose owner wake settles Bot-level
    // Local consent. Older readers must not replay it with the historical
    // one-Run scope, so the new version waits for the schema 75 reader floor.
    let first_use_owner_wake = allow
        && view.reason == ApprovalReason::FirstUseLocal
        && solo
        && view.lasting_scope.is_none()
        && run.as_ref().is_some_and(|run| {
            matches!(
                run.origin,
                RunOrigin::ProcessEvent | RunOrigin::SubagentDelivery
            )
        });
    let (mut decision, mut result) = decision_draft(
        approval,
        account.id,
        &view,
        allow,
        lasting,
        lasting_rule,
        final_draft,
    );
    if first_use_owner_wake {
        decision = decision.at_version(3);
    }
    let mut drafts = vec![decision];
    if lasting && view.reason == ApprovalReason::FirstUseLocal {
        // The owner's answer covers every Bot of theirs on this Computer; the
        // result names the scope so a client can say so.
        result.scope = Some(ApprovalScope::LocalComputer {
            computer: first_use_computer,
        });
    }
    if let Some(computer) = update_computer
        && lasting
    {
        // "Update this Computer automatically from now on" is the machine's
        // update policy, not a rule: the owner's answer records it in the
        // same transaction as the decision, so a Settings reader and a
        // replayed Space agree on what the owner chose.
        let sharing = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .computers
                .get(&computer)
                .map(|computer| computer.sharing)
                .ok_or_else(|| ApiError::internal("the Computer is gone"))?
        };
        result.scope = Some(ApprovalScope::ComputerUpdate { computer });
        drafts.push(
            EventDraft::new(
                EventKind::ComputerUpdated,
                Author::User(account.id),
                json!({
                    "computer": computer,
                    "sharing": sharing,
                    "update_policy": neha::record::ComputerUpdatePolicy::Auto,
                }),
            )
            .at_version(3),
        );
    }
    if allow
        && lasting
        && view.reason == ApprovalReason::FirstUseLocal
        && computer_owner == Some(account.id)
    {
        // "Always allow all my Bots" is the machine's execution policy, not
        // only a consent set on the projection: write the policy in the same
        // transaction so a Settings reader and a replayed Space agree.
        drafts.push(EventDraft::new(
            EventKind::LocalExecutionPolicySet,
            Author::User(account.id),
            json!({
                "computer": first_use_computer,
                "policy": neha::record::LocalExecutionPolicy::Allow,
            }),
        ));
    }
    drafts.extend(lasting_consequences(
        context,
        &view,
        path_style,
        &screen_rules,
        lasting_rule,
        LastingFolders {
            write: lasting_grant.as_deref(),
            read: lasting_read_grant.as_deref(),
        },
        lasting,
        &mut result,
    )?);
    if !allow && run.as_ref().is_some_and(|run| run.quiet) {
        // A quiet Watcher check has no Model loop to resume after a denial, so
        // the answer cancels it here: no Chat Message, and the Automation keeps
        // its normal state.
        drafts.push(neha_bot::run::finish_run(
            view.bot,
            view.acting,
            view.run,
            RunStatus::Cancelled,
            None,
            neha::usage::Usage::default(),
            Some("You denied the Watcher action, so the check stopped.".to_owned()),
            run.as_ref().and_then(|run| run.tainted),
            external_taint,
            false,
        ));
    }
    let result_value = serde_json::to_value(&result).map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result_value),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    if releases_first_use_claim(&view) {
        context
            .core
            .runs
            .release_first_use((view.bot, view.acting, first_use_computer));
    }

    Outcome::typed(
        appended.events.last().map(|event| event.seq),
        result,
        vec![view.bot],
        appended.events,
    )
}

/// Refuses a lasting answer to a system-permission guide card.
///
/// Its Allow lets the one waiting call proceed; it never records a lasting
/// rule or a machine policy, so an "always allow" is not a shape this card
/// can take.
fn refuse_permission_lasting(view: &ApprovalView, lasting: bool) -> Result<(), ApiError> {
    if lasting && view.reason == ApprovalReason::ComputerPermission {
        return Err(ApiError::invalid_argument(
            "a system permission card only allows this one time",
        ));
    }
    Ok(())
}

/// Refuses a lasting answer to a card whose SSH Computer changed while it
/// waited.
///
/// A lasting answer writes an Allow rule bound to the Computer. The Computer
/// may have moved to another host, directory, or fingerprint since the card
/// was written, and a rule made for the earlier settings must not cover the
/// later ones. The answer may then allow this action once only; the dispatch
/// refuses the action itself when the settings differ.
fn refuse_stale_ssh_lasting(
    state: &neha_record::state::State,
    view: &ApprovalView,
    lasting: bool,
) -> Result<(), ApiError> {
    let Some(recorded) = view.ssh_settings.as_deref() else {
        return Ok(());
    };
    if !lasting {
        return Ok(());
    }
    let current = state.computers.get(&view.computer).and_then(|computer| {
        computer
            .ssh
            .as_ref()
            .map(|config| neha_ssh::settings_digest(config, &computer.working_dir))
    });
    if current.as_deref() == Some(recorded) {
        return Ok(());
    }
    Err(ApiError::invalid_argument(
        "the SSH Computer changed while its approval waited, so this approval can only allow this action once",
    ))
}

/// Refuses a lasting answer to a Space management action that only allows
/// itself once.
fn refuse_scoped_management_lasting(
    context: &ApprovalsEnv<'_>,
    view: &ApprovalView,
    lasting: bool,
) -> Result<(), ApiError> {
    if view.reason != ApprovalReason::SpaceManagement || !lasting {
        return Ok(());
    }
    // The card records the reach it offered. A card with none can never make
    // a rule, whatever today's tool policy would derive, and a card a Run no
    // User started answers once even when an older policy named a scope.
    if view.lasting_scope.is_none() {
        return Err(ApiError::invalid_argument(
            "this Space management action only allows this one time",
        ));
    }
    // Today's policy decides the command even when an older card promised a
    // scope: a boundary action never gains a lasting answer by upgrading. The
    // card's arguments are decoded exactly as the command would decode them;
    // an unreadable representation can only answer once.
    let Ok(management) = neha_loop::tools::space_management_call(&view.tool, &view.arguments)
    else {
        return Err(ApiError::invalid_argument(
            "this Space management action only allows this one time",
        ));
    };
    if neha_loop::tools::space_management_lasting_scope(&management).is_none() {
        return Err(ApiError::invalid_argument(
            "this Space management action only allows this one time",
        ));
    }
    if let neha_loop::tools::SpaceManagementCall::UpdateComputer(arguments) = &management
        && context
            .computers
            .links
            .update_info(arguments.computer)
            .and_then(|info| info.capability)
            != Some(neha::computer::ComputerUpdateCapability::OneClick)
    {
        return Err(ApiError::invalid_argument(
            "only a self-updating Computer can be set to update automatically",
        ));
    }
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(run) = state.runs.get(&view.run) else {
        // A cold start reads a settled card from the projection, but Hot no
        // longer carries an ended Run. Only a live Run can make a new rule.
        return Err(ApiError::invalid_argument(
            "this approval's Run is no longer available",
        ));
    };
    if !state.attended_for_management(run) {
        return Err(ApiError::invalid_argument(
            "a Run no User started cannot make a lasting management answer",
        ));
    }
    Ok(())
}

/// The Local Computer a Computer update card names, when the card is one.
///
/// A card whose arguments no longer decode as an update names nothing: every
/// path that reads this then refuses rather than guessing a machine.
fn update_card_computer(view: &ApprovalView) -> Option<Id> {
    if view.reason != ApprovalReason::SpaceManagement
        || view.tool != neha_loop::tools::SPACE_UPDATE_COMPUTER
    {
        return None;
    }
    match neha_loop::tools::space_management_call(&view.tool, &view.arguments) {
        Ok(neha_loop::tools::SpaceManagementCall::UpdateComputer(arguments)) => {
            Some(arguments.computer)
        }
        _ => None,
    }
}

/// Refuses a Computer update card answered by anyone but the machine's owner.
///
/// The Space management path lets a Bot's owner answer in a Group, but nobody
/// updates someone else's machine however they reached the card; the record
/// answers the owner alone, and an undecodable card is refused outright.
fn refuse_update_card_from_non_owner(
    context: &ApprovalsEnv<'_>,
    view: &ApprovalView,
    computer: Option<Id>,
    account: Id,
) -> Result<(), ApiError> {
    if view.tool != neha_loop::tools::SPACE_UPDATE_COMPUTER
        || view.reason != ApprovalReason::SpaceManagement
    {
        return Ok(());
    }
    let Some(computer) = computer else {
        return Err(ApiError::invalid_argument(
            "this Computer update card names no Computer",
        ));
    };
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let owned = state
        .computers
        .get(&computer)
        .is_some_and(|machine| machine.kind == "local" && machine.owner == account);
    if !owned {
        return Err(ApiError::forbidden(
            "only the Computer's owner answers its update approval",
        ));
    }
    Ok(())
}

/// Reads whether the approval waits in a Group, refusing an answer from
/// someone who may not give it.
///
/// A Group's writer answers a Group's approval; a Space management approval
/// only the acting User or the Bot's owner answers; a Chat's approval only the
/// User the Bot acts for. The second pair of checks reads as missing rather
/// than refused: a reader who cannot act in the Conversation never learns the
/// approval exists.
fn answerable_group(state: &State, view: &ApprovalView, account: Id) -> Result<bool, ApiError> {
    match state.approval_refusal(view, account) {
        // Both Board and Group decisions take the container lock.
        None => Ok(neha_record::state::StateAccess::is_threaded_container(
            state, view.chat,
        )),
        Some(ApprovalRefusal::NotActing) => Err(ApiError::forbidden(
            "only the User the Bot acts for answers an approval",
        )),
        Some(ApprovalRefusal::NotComputerOwner) => Err(ApiError::forbidden(
            "only the Local Computer's owner answers its approvals",
        )),
        Some(ApprovalRefusal::NotWriter) => Err(ApiError::forbidden(
            "only a Group writer answers an approval",
        )),
        Some(ApprovalRefusal::ManagementOnly) => Err(ApiError::forbidden(
            "only the acting User or the Bot's owner answers a Space management approval",
        )),
        Some(ApprovalRefusal::Unreachable) => Err(ApiError::not_found("no such Approval")),
    }
}

/// Refuses a lasting grant from anyone but the Bot's owner.
///
/// A lasting answer writes a folder grant for every later run on the owner's
/// Computer, so only the owner widens its machine access. The acting User
/// still allows this one action.
fn refuse_non_owner_grant(
    context: &ApprovalsEnv<'_>,
    view: &ApprovalView,
    account: Id,
    lasting: bool,
) -> Result<(), ApiError> {
    if !matches!(
        view.reason,
        ApprovalReason::Grant | ApprovalReason::ReadGrant
    ) || !lasting
    {
        return Ok(());
    }
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let owner = state
        .bots
        .get(&view.bot)
        .map(|bot| bot.owner)
        .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
    if owner != account {
        return Err(ApiError::forbidden(
            "only the Bot's owner grants file access",
        ));
    }
    Ok(())
}

/// The Computer whose first use a lasting answer consents to: the target
/// machine on an ordinary first-use card, or the transferred source that the
/// card's lasting range names when a copy's destination is another Computer.
fn first_use_consent_computer(view: &ApprovalView) -> Id {
    if view.reason == ApprovalReason::FirstUseLocal
        && let Some(ApprovalScope::LocalComputer { computer }) = &view.lasting_scope
    {
        return *computer;
    }
    view.computer
}

/// Returns the application grant an application card offers, after checking
/// that the card's readable application and durable scope name the same target.
fn app_grant_scope(view: &ApprovalView) -> Result<Option<&ApprovalScope>, ApiError> {
    if !matches!(
        view.reason,
        ApprovalReason::AppAccess | ApprovalReason::AppForeground
    ) {
        return Ok(None);
    }
    let app = view.app.as_ref().ok_or_else(|| {
        ApiError::invalid_argument("this application approval names no application")
    })?;
    // An unattended or shared Run offers no lasting application range; the
    // card still accepts a one-time Allow/Deny and never writes a grant.
    let Some(scope) = view.lasting_scope.as_ref() else {
        return Ok(None);
    };
    let ApprovalScope::AppGrant {
        computer,
        app_id,
        app_name,
        ..
    } = scope
    else {
        return Err(ApiError::invalid_argument(
            "this application approval offers no application grant",
        ));
    };
    if *computer != view.computer || app_id != &app.app_id || app_name != &app.app_name {
        return Err(ApiError::invalid_argument(
            "the application approval's grant names a different application",
        ));
    }
    Ok(Some(scope))
}

/// Whether an answered or expired card still owns the Local first-use claim
/// that its combined application answer consumed.
fn releases_first_use_claim(view: &ApprovalView) -> bool {
    view.reason == ApprovalReason::FirstUseLocal
        || (view.reason == ApprovalReason::AppAccess
            && view.app.as_ref().is_some_and(|app| app.also_allow_local))
}

/// Refuses an answer whose shape the approval cannot take: a lasting denial, or
/// a lasting first use that is not the machine owner's "all my Bots" answer.
fn check_answer_shape(
    view: &ApprovalView,
    account: Id,
    computer_owner: Option<Id>,
    allow: bool,
    lasting: bool,
) -> Result<(), ApiError> {
    let app_scope = app_grant_scope(view)?;
    // A card that names no lasting range cannot be answered with one. The
    // planner nulls it for unattended Runs, and a legacy card written before
    // the field existed offers no range the User could see, so "Always allow"
    // must not invent a rule behind the card.
    if lasting && view.lasting_scope.is_none() {
        return Err(ApiError::invalid_argument(
            "this approval offers no lasting answer",
        ));
    }
    if lasting
        && view.reason == ApprovalReason::FirstUseLocal
        && !(matches!(
            view.lasting_scope,
            Some(ApprovalScope::LocalComputer { .. })
        ) && computer_owner == Some(account))
    {
        return Err(ApiError::invalid_argument(
            "only the machine owner can allow every Bot on a Local Computer",
        ));
    }
    if lasting && app_scope.is_some() && computer_owner != Some(account) {
        return Err(ApiError::invalid_argument(
            "only the machine owner can grant an application lasting access",
        ));
    }
    if lasting && !allow {
        return Err(ApiError::invalid_argument(
            "a lasting answer can only be an allow",
        ));
    }
    Ok(())
}

/// Checks, under the locks, that the answer still lands: the approval still
/// waits, its Run still waits for it, and nobody decided it in between.
fn revalidate_under_locks(
    state: &State,
    view: &ApprovalView,
    current_approval: Option<&ApprovalView>,
    approval: Id,
    account: Id,
) -> Result<(), ApiError> {
    if state.approval_refusal(view, account).is_some() {
        return Err(ApiError::not_found("no such Approval"));
    }
    let waits = state
        .runs
        .get(&view.run)
        .is_some_and(|run| run.status == RunStatus::Waiting && run.approval == Some(approval));
    if !waits {
        return Err(ApiError::invalid_argument(
            "the run no longer waits for this approval",
        ));
    }
    if current_approval.is_none_or(|view| view.decided.is_some() || view.expired) {
        return Err(ApiError::invalid_argument(
            "the approval is already decided",
        ));
    }
    Ok(())
}

/// Records the approval's expiry in place of an answer.
async fn record_expiry(
    context: &ApprovalsEnv<'_>,
    command_id: Id,
    fingerprint: String,
    approval: Id,
    view: &ApprovalView,
    account: Id,
    due: neha_bot::expiry::DueRequest,
) -> Result<Outcome, ApiError> {
    let result = serde_json::to_value(ApprovalDecisionResult {
        approval,
        run: view.run,
        user: account,
        status: ApprovalDecisionStatus::Expired,
        rules: None,
        rule: None,
        overridden: None,
        grant: None,
        scope: None,
        read_grant: None,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account,
        command_id,
        fingerprint,
        vec![neha_bot::expiry::expiry_draft(due)],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    if releases_first_use_claim(view) {
        context.core.runs.release_first_use((
            view.bot,
            view.acting,
            first_use_consent_computer(view),
        ));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![view.bot],
        events: appended.events,
    })
}

/// Refuses a lasting answer whose rule or grant cannot be written as the
/// approval stands.
///
/// A rule needs the path style and raw scope the card was recorded with, and
/// the Bot still on the Computer it was on. A grant needs a folder that can
/// become one, and a Bot whose final Computer serves granted folders: before
/// the machine greets this Space process, unknown is treated as unsupported.
/// A refused answer writes no decision, so the approval stays pending and the
/// owner can narrow access and answer again.
fn check_lasting_grant(
    context: &ApprovalsEnv<'_>,
    view: &ApprovalView,
    lasting: bool,
    lasting_grant: Option<&str>,
    lasting_read_grant: Option<&str>,
    path_style: neha::folder::PathStyle,
) -> Result<(), ApiError> {
    if !lasting {
        return Ok(());
    }
    if app_grant_scope(view)?.is_some() {
        // An application grant is machine-level identity, not a folder rule:
        // it needs no path style, folder fence, or daemon grant capability.
        // The answer-shape check above already restricted it to the owner.
        return Ok(());
    }
    if view.path_style.is_none() {
        return Err(ApiError::invalid_argument(
            "this approval was recorded before path styles; allow this action once",
        ));
    }
    if view.lasting_scope.is_some() && view.lasting_scope_display.is_none() {
        return Err(ApiError::invalid_argument(
            "this approval was recorded before raw scopes; allow this action once",
        ));
    }
    // A Space MCP server's card is judged by the server's own access. A
    // Computer MCP card names a synthetic server id with no Space record, and
    // a built-in or legacy card names none, so they still need the Bot on the
    // Computer the card was written for.
    let computer_target = match view.server {
        None => true,
        Some(server) => neha::computer::is_computer_mcp_server(server),
    };
    if computer_target {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .bots
            .get(&view.bot)
            .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
        // The card may name the Home Computer or any Computer the owner still
        // grants this Bot; a revoked Grant fails the lasting answer.
        let uses_target = bot.computer == view.computer
            || (bot.owner == view.acting
                && state.has_computer_grant(view.computer, bot.id)
                && state
                    .computers
                    .get(&view.computer)
                    .is_some_and(|computer| computer.owner == view.acting));
        if !uses_target {
            let moved = bot.computer != view.computer;
            return Err(ApiError::invalid_argument(if moved {
                "the Bot moved to another Computer; this approval can only allow this action once"
            } else {
                "the Bot no longer uses that Computer; this approval can only allow this action once"
            }));
        }
    }
    if matches!(
        view.reason,
        ApprovalReason::Grant | ApprovalReason::ReadGrant
    ) && view.lasting_scope.is_none()
    {
        return Err(ApiError::invalid_argument(
            "this grant cannot become lasting",
        ));
    }
    let grant = lasting_grant.or(lasting_read_grant);
    if matches!(
        view.reason,
        ApprovalReason::Grant | ApprovalReason::ReadGrant
    ) && grant.is_none()
    {
        return Err(ApiError::invalid_argument(
            "the action has no folder that can become a lasting grant",
        ));
    }
    if let Some(folder) = grant
        && context
            .computers
            .links
            .read_isolation(view.computer)
            .is_some_and(|isolation| {
                isolation
                    .denied
                    .iter()
                    .any(|denied| neha::folder::path_is_within(denied, folder, path_style))
            })
    {
        // A lasting answer cannot widen over a store the machine protects;
        // the card may only allow one action.
        return Err(ApiError::invalid_argument(
            "this folder holds a protected path, so it can only be allowed once",
        ));
    }
    if let Some(folder) = grant
        && !persistable_grant_for(folder, path_style)
    {
        // A card written before the folder rule was checked can name a folder
        // no grant may carry; only the one action is allowed then.
        return Err(ApiError::invalid_argument(
            "this grant cannot become lasting",
        ));
    }
    if grant.is_some() {
        // A lasting answer writes a permanent grant, so it needs what a Bot
        // update grant needs: the Bot's final Computer must serve granted
        // folders.
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let computer = state
            .computers
            .get(&view.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        // Only a Local Computer's daemon accepts granted folders. A Hosted
        // Computer serves none, and an SSH Computer has no daemon to fence
        // one, so neither can turn an answer into a lasting folder grant.
        if computer.kind != "local" {
            return Err(ApiError::invalid_argument(
                "only a Local Computer serves granted folders, so the approval cannot become a lasting grant",
            ));
        }
        let access = context
            .computers
            .links
            .access_capabilities(computer.id)
            .unwrap_or(AccessCapabilities::UNSUPPORTED);
        if !access.grants {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support granted folders, so the approval cannot become a lasting grant",
            ));
        }
        if access.path_style != path_style {
            return Err(ApiError::invalid_argument(
                "this Computer's path style changed, so the approval cannot become a lasting grant",
            ));
        }
    }
    Ok(())
}

/// The folders a lasting answer writes: a write grant and a read-only grant,
/// either of which may be absent.
struct LastingFolders<'a> {
    write: Option<&'a str>,
    read: Option<&'a str>,
}

/// The Authority event one lasting application answer writes.
///
/// The event author is the answering account, not necessarily the Run's acting
/// User: a shared container admits the machine owner's lasting answer.
fn app_grant_consequence(view: &ApprovalView, user: Id) -> Result<Option<EventDraft>, ApiError> {
    let Some(scope) = app_grant_scope(view)? else {
        return Ok(None);
    };
    let ApprovalScope::AppGrant {
        computer,
        app_id,
        app_name,
        allow_foreground,
        ..
    } = scope
    else {
        unreachable!("app_grant_scope returns only an application grant");
    };
    let allow_foreground = match view.reason {
        ApprovalReason::AppAccess => *allow_foreground,
        ApprovalReason::AppForeground => true,
        _ => unreachable!("app_grant_scope is none for other reasons"),
    };
    Ok(Some(EventDraft::new(
        EventKind::ComputerAppGrantSet,
        Author::User(user),
        serde_json::to_value(neha::record::ComputerAppGrantSet {
            computer: *computer,
            app_id: app_id.clone(),
            app_name: app_name.clone(),
            allow_foreground,
        })
        .map_err(json_error)?,
    )))
}

/// The events a lasting answer adds to its decision: the rules it writes,
/// the ask rule it retires, and the grant it records. The result learns the
/// rule identifiers, the retired rule, and the grant.
#[allow(clippy::too_many_arguments)]
fn lasting_consequences(
    context: &ApprovalsEnv<'_>,
    view: &ApprovalView,
    path_style: neha::folder::PathStyle,
    screen_rules: &Option<Vec<(Id, Option<&'static str>)>>,
    lasting_rule: Option<Id>,
    folders: LastingFolders<'_>,
    lasting: bool,
    result: &mut ApprovalDecisionResult,
) -> Result<Vec<EventDraft>, ApiError> {
    let mut drafts = Vec::new();
    if lasting && let Some(draft) = app_grant_consequence(view, result.user)? {
        if let Some(scope) = &view.lasting_scope {
            result.scope = Some(scope.clone());
        }
        drafts.push(draft);
    }
    if let Some(rules) = screen_rules {
        result.rules = Some(rules.iter().map(|(rule, _)| *rule).collect());
        for (rule, new_tool) in rules {
            // A tool an earlier answer's rule already covers stays covered by
            // that rule: the answer names it in `result.rules` and writes
            // nothing, so no duplicate can outlive the rule it duplicates.
            let Some(tool) = new_tool else {
                continue;
            };
            drafts.push(
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(view.acting),
                    json!({
                        "rule": rule,
                        "bot": view.bot,
                        "computer": view.computer,
                        "user": view.acting,
                        "effect": RuleEffect::Allow,
                        "tool": tool,
                        "command_prefix": Value::Null,
                        "path_prefix": Value::Null,
                        "server": Value::Null,
                        "skill": Value::Null,
                        "script": Value::Null,
                        // Only a rule this consent wrote covers a screen
                        // action; a rule that merely shares a tool name is
                        // no consent.
                        "screen": view.reason == ApprovalReason::FirstScreenUse,
                        "app_computer": (view.reason == ApprovalReason::FirstAppControl).then_some(view.computer),
                    }),
                )
                .acting(view.acting),
            );
        }
    } else if let Some(rule) = lasting_rule {
        let derived = recorded_derived_rule(view, path_style)?;
        ensure_lasting_target_exists(context, view, &derived)?;
        result.rule = Some(rule);
        // The ask rule the User just answered is obsolete only when the
        // derived allow rule covers everything the ask rule covered; a
        // narrower allow rule lets the wider ask stay for the rest.
        // Only the Ask rule that actually asked can be removed by the answer:
        // a rule that merely guarded an ambiguous command (or an Allow rule)
        // stays. A script's Allow covers only the Ask for that same skill and
        // script.
        let overridden = if matches!(
            view.reason,
            ApprovalReason::Rule | ApprovalReason::SpaceManagement
        ) && !view.ambiguous
        {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let ssh = state
                .computers
                .get(&view.computer)
                .is_some_and(|computer| computer.kind == "ssh");
            view.rule
                .and_then(|rule| state.rules.iter().find(|view| view.rule == rule))
                .filter(|ask| ask.effect == RuleEffect::Ask)
                .filter(|ask| {
                    neha_bot::approval::rule_covers_for_target(&derived, ask, path_style, ssh)
                })
                .map(|ask| ask.rule)
        } else {
            None
        };
        drafts.push(
            EventDraft::new(
                EventKind::RuleAdded,
                Author::User(view.acting),
                json!({
                    "rule": rule,
                    "bot": view.bot,
                    "computer": view.computer,
                    "user": view.acting,
                    "effect": RuleEffect::Allow,
                    "tool": derived.tool,
                    "command_prefix": derived.command_prefix,
                    "path_prefix": derived.path_prefix,
                    "server": derived.server,
                    "skill": derived.skill,
                    "script": derived.script,
                }),
            )
            .acting(view.acting),
        );
        if let Some(overridden) = overridden {
            result.overridden = Some(overridden);
            drafts.push(
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(view.acting),
                    json!({"rule": overridden, "bot": view.bot, "user": view.acting}),
                )
                .acting(view.acting),
            );
        }
    }
    if let Some(folder) = folders.write {
        let grants = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let bot = state
                .bots
                .get(&view.bot)
                .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
            let current = if bot.computer == view.computer {
                &bot.grants
            } else {
                bot.computer_access
                    .get(&view.computer)
                    .map_or(&[] as &[String], |access| access.grants.as_slice())
            };
            grants_with_for(current, folder, path_style)?
        };
        result.grant = Some(folder.to_owned());
        drafts.push(EventDraft::new(
            EventKind::BotUpdated,
            Author::User(view.acting),
            json!({
                "bot": view.bot,
                "computer": view.computer,
                "grants": grants,
            }),
        ));
    }
    if let Some(folder) = folders.read {
        // A read-only grant is the write list's counterpart: it never joins
        // the write list, so the Bot can read the folder and not change it.
        let grants = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let bot = state
                .bots
                .get(&view.bot)
                .ok_or_else(|| ApiError::internal("the Bot is gone"))?;
            let current = if bot.computer == view.computer {
                &bot.read_grants
            } else {
                bot.computer_access
                    .get(&view.computer)
                    .map_or(&[] as &[String], |access| access.read_grants.as_slice())
            };
            grants_with_for(current, folder, path_style)?
        };
        result.read_grant = Some(folder.to_owned());
        drafts.push(EventDraft::new(
            EventKind::BotUpdated,
            Author::User(view.acting),
            json!({
                "bot": view.bot,
                "computer": view.computer,
                "read_grants": grants,
            }),
        ));
    }
    Ok(drafts)
}

/// The decision event and the result every answer returns.
fn decision_draft(
    approval: Id,
    account: Id,
    view: &ApprovalView,
    allow: bool,
    lasting: bool,
    lasting_rule: Option<Id>,
    outgoing_draft: Option<neha::record::OutgoingDraftValues>,
) -> (EventDraft, ApprovalDecisionResult) {
    let mut data = json!({
        "approval": approval,
        "run": view.run,
        "allow": allow,
        "lasting": lasting,
        "user": account,
        "rule": lasting_rule,
    });
    let mut decision = EventDraft::new(
        EventKind::ApprovalDecided,
        Author::User(account),
        data.clone(),
    );
    if let Some(values) = outgoing_draft {
        data["outgoing_draft"] = json!(values);
        decision =
            EventDraft::new(EventKind::ApprovalDecided, Author::User(account), data).at_version(2);
    }
    let decision = decision.acting(account);
    // The caller completes this answer with the rule, scope, and grant the
    // decision produced; the declared type keeps those additions in contract.
    let result = ApprovalDecisionResult {
        approval,
        run: view.run,
        user: account,
        status: if allow {
            ApprovalDecisionStatus::Allowed
        } else {
            ApprovalDecisionStatus::Denied
        },
        rules: None,
        rule: None,
        overridden: None,
        grant: None,
        scope: (allow
            && lasting
            && matches!(&view.lasting_scope, Some(ApprovalScope::AppGrant { .. })))
        .then(|| view.lasting_scope.clone())
        .flatten(),
        read_grant: None,
    };
    (decision, result)
}

/// Refuses a lasting rule whose package component left while the card waited.
fn ensure_lasting_target_exists(
    context: &ApprovalsEnv<'_>,
    view: &ApprovalView,
    derived: &DerivedRule,
) -> Result<(), ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if let Some(server) = derived.server
        && !state
            .mcps_of(view.bot, view.acting)
            .iter()
            .any(|known| known.server == server)
    {
        // A Computer MCP server has no Space record: the card's synthetic id
        // is valid only while its Computer is still known and reports that
        // configured server. A deleted Space MCP server fails the same check
        // below as an unavailable Space server, without a Computer-moved
        // message.
        let known = state.computers.contains_key(&view.computer)
            && context
                .computers
                .links
                .mcp_servers(view.computer)
                .iter()
                .any(|known| {
                    neha::computer::computer_mcp_server_id(view.computer, &known.name) == server
                });
        if !known {
            return Err(ApiError::invalid_argument(
                "the approved MCP server is no longer available to this Bot",
            ));
        }
    }
    if let Some(skill) = derived.skill {
        let known = state
            .skills_of(view.bot)
            .into_iter()
            .find(|known| known.id == skill);
        if known.as_ref().is_none_or(|known| {
            derived
                .script
                .as_deref()
                .is_some_and(|script| !known.scripts.iter().any(|known| known.name == script))
        }) {
            return Err(ApiError::invalid_argument(
                "the approved Skill or script is no longer available to this Bot",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::id::Id;
    use serde_json::json;

    #[test]
    fn a_lasting_answer_is_refused_when_the_card_offers_no_lasting_scope() {
        let owner = Id::new();
        let view: ApprovalView = serde_json::from_value(json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "computer": Id::new(),
            "chat": Id::new(),
            "acting": owner,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "process_write",
            "arguments": {"session": "bg-1", "input": "x"},
            "summary": "process_write",
            "reason": "first_use_local",
            "ambiguous": false,
            "cautions": [],
            "lasting_scope": null,
            "decided": null,
            "expired": false,
            "seq": neha::seq::Seq::from_i64(1).unwrap(),
        }))
        .expect("an unattended first-use card");
        let refused = check_answer_shape(&view, owner, Some(owner), true, true)
            .expect_err("a lasting answer cannot invent a scope the card never offered");
        assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(format!("{refused}").contains("offers no lasting answer"));
    }

    #[test]
    fn a_system_permission_card_never_takes_a_lasting_answer() {
        let owner = Id::new();
        let computer = Id::new();
        let view: ApprovalView = serde_json::from_value(json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "computer": computer,
            "chat": Id::new(),
            "acting": owner,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "app_observe",
            "arguments": {"app": "app-1", "screenshot": true},
            "summary": "要在「Desk Mac」上查看和操作桌面应用，请先在系统设置中开启可访问性权限。",
            "reason": "computer_permission",
            "ambiguous": false,
            "cautions": [],
            "lasting_scope": {"local_computer": {"computer": computer}},
            "decided": null,
            "expired": false,
            "seq": neha::seq::Seq::from_i64(1).unwrap(),
        }))
        .expect("a system permission card");
        let refused = refuse_permission_lasting(&view, true)
            .expect_err("a permission card can only allow its one waiting call");
        assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(format!("{refused}").contains("only allows this one time"));
        refuse_permission_lasting(&view, false)
            .expect("a one-time Allow or Deny is the card's answer shape");
    }

    fn application_view(reason: ApprovalReason) -> ApprovalView {
        let computer = Id::new();
        let app_id = "com.example.notes";
        serde_json::from_value(json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "computer": computer,
            "chat": Id::new(),
            "acting": Id::new(),
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "app_act",
            "arguments": {"actions": [{"kind": "activate"}]},
            "summary": "Notes",
            "reason": reason,
            "app": {
                "app_id": app_id,
                "app_name": "Notes",
                "window_title": "Inbox",
                "also_allow_local": false,
            },
            "ambiguous": false,
            "cautions": [],
            "lasting_scope": {"app_grant": {
                "computer": computer,
                "app_id": app_id,
                "app_name": "Notes",
                "allow_foreground": reason == ApprovalReason::AppForeground,
                "also_allow_local": false,
            }},
            "decided": null,
            "expired": false,
            "seq": neha::seq::Seq::from_i64(1).unwrap(),
        }))
        .expect("an application approval")
    }

    #[test]
    fn only_the_machine_owner_can_make_an_application_answer_lasting() {
        let owner = Id::new();
        let other = Id::new();
        for reason in [ApprovalReason::AppAccess, ApprovalReason::AppForeground] {
            let view = application_view(reason);
            check_answer_shape(&view, owner, Some(owner), true, true)
                .expect("the machine owner may make the grant lasting");
            let error = check_answer_shape(&view, other, Some(owner), true, true)
                .expect_err("another User only allows this Run");
            assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
            check_answer_shape(&view, other, Some(owner), true, false)
                .expect("a one-time answer remains available to the acting User");
        }
    }

    #[test]
    fn an_application_grant_must_name_the_cards_application() {
        let mut view = application_view(ApprovalReason::AppAccess);
        view.lasting_scope = Some(ApprovalScope::AppGrant {
            computer: view.computer,
            app_id: "com.example.other".to_owned(),
            app_name: view.app.as_ref().unwrap().app_name.clone(),
            allow_foreground: false,
            also_allow_local: false,
        });
        let error = app_grant_scope(&view).expect_err("a mismatched grant is refused");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }

    #[test]
    fn a_lasting_application_answer_writes_the_owners_grant_not_a_rule() {
        let owner = Id::new();
        for reason in [ApprovalReason::AppAccess, ApprovalReason::AppForeground] {
            let view = application_view(reason);
            let draft = app_grant_consequence(&view, owner)
                .expect("the application scope validates")
                .expect("an application answer writes a grant");
            assert_eq!(draft.kind, EventKind::ComputerAppGrantSet);
            assert_eq!(draft.author, Author::User(owner));
            assert_eq!(draft.data["computer"], json!(view.computer));
            assert_eq!(draft.data["app_id"], "com.example.notes");
            assert_eq!(
                draft.data["allow_foreground"],
                json!(reason == ApprovalReason::AppForeground)
            );

            let (decision, result) =
                decision_draft(view.approval, owner, &view, true, true, None, None);
            assert_eq!(decision.kind, EventKind::ApprovalDecided);
            assert_eq!(decision.data["lasting"], json!(true));
            assert!(result.rule.is_none());
            assert_eq!(result.scope, view.lasting_scope);
        }
    }

    #[test]
    fn a_one_time_application_answer_keeps_the_offer_for_the_reducer() {
        let owner = Id::new();
        let mut view = application_view(ApprovalReason::AppAccess);
        view.app.as_mut().unwrap().also_allow_local = true;
        assert!(releases_first_use_claim(&view));
        let (decision, result) =
            decision_draft(view.approval, owner, &view, true, false, None, None);
        assert_eq!(decision.data["lasting"], json!(false));
        assert!(result.scope.is_none());
        assert!(
            view.lasting_scope.is_some(),
            "the reducer reads the offered scope"
        );
    }
}
