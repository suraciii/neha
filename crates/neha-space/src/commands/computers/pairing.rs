//! Pairing, device admission, and the roster helpers Computer views use.

use super::*;

/// Adds a real Computer a User paired, and returns it as a client sees it.
///
/// When `grant_primary` is false the Computer is recorded without a Grant and
/// no later step of this command adds one; the owner chooses a Bot separately.
pub(crate) async fn computer_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    code: String,
    grant_primary: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store(), command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Take the attempt's place before any lookup: two connections cannot both
    // read a count below the limit and then both proceed.
    if !context.pairings().lock().await.reserve(account.id) {
        return Err(rate_limited(
            "too many pairing attempts; wait a minute and try again",
        ));
    }
    // Only a refused code stays counted as a failure; a successful approval,
    // or a lookup that failed for a reason the User did not cause, frees the
    // place at once.
    let (machine, workspace, computer) = match approve_pairing(context, account, &code).await {
        Ok(approved) => {
            context.pairings().lock().await.settle(account.id, false);
            approved
        }
        Err(error) => {
            let failed = error.code() == ErrorCode::InvalidArgument;
            context.pairings().lock().await.settle(account.id, failed);
            return Err(error);
        }
    };

    // The reserve wrote this machine's token row, unfinalized. Finalize it
    // before the record: only when the token is final may the Space publish a
    // Computer, so a success result is only ever recorded with a token the
    // machine can authenticate with. A failure here leaves no record and the
    // claim is given back.
    match context
        .identity()
        .finalize_pairing(account.id, computer)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(
                target: "neha::computer",
                event = "computer.pairing.finish.failed",
                computer_id = %computer,
                reason = "claim_vanished",
                "a pairing claim vanished before it was finished"
            );
            let _ = context
                .identity()
                .release_pairing(account.id, computer)
                .await;
            return Err(ApiError::internal(
                "the pairing claim could not be finished",
            ));
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::computer",
                event = "computer.pairing.finish.failed",
                computer_id = %computer,
                reason = "identity",
                error_message = scrub_error(&error.to_string()).as_str(),
                "cannot finish a pairing claim"
            );
            let _ = context
                .identity()
                .release_pairing(account.id, computer)
                .await;
            return Err(identity_error(error));
        }
    }

    // A User who already has a Primary Bot on another Computer grants it this
    // new one in the same append unless the caller opts out, so the Bot can
    // use the machine as soon as it appears in the Computer list. The
    // decisions lock holds that Primary Bot choice still from the read through
    // the append: a concurrent Primary switch or Bot deletion must not point
    // the grant at a Bot that no longer qualifies, nor fail the pairing after
    // the claim was finalized.
    let decisions = if grant_primary {
        Some(context.locks().approvals().await)
    } else {
        None
    };
    let primary = if grant_primary {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.primary_bot(account.id).filter(|bot| {
            state
                .bots
                .get(bot)
                .is_some_and(|view| view.computer != computer)
        })
    } else {
        None
    };
    let draft = EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(account.id),
        json!({
            "computer": computer,
            "owner": account.id,
            "kind": "local",
            "workspace": workspace,
            "name": machine,
            "sharing": "shared",
            "space": false,
        }),
    );
    let mut drafts = vec![draft];
    if let Some(bot) = primary {
        drafts.push(EventDraft::new(
            EventKind::ComputerGrantAdded,
            Author::User(account.id),
            json!({"computer": computer, "bot": bot}),
        ));
    }
    let mut granted_bots: Vec<Id> = primary.into_iter().collect();
    granted_bots.sort_by_key(|id| id.to_string());
    // The pairing answer is the same view a listing shows: a machine that has
    // not greeted this Space process yet serves no access, so it must not
    // promise capabilities its first handshake may refuse.
    let added = ComputerView {
        id: computer,
        owner: account.id,
        kind: "local".to_owned(),
        online: false,
        working_dir: workspace,
        name: machine,
        sharing: ComputerSharing::Shared,
        space: false,
        screen_geometry: None,
        // This command finalized the machine's credential before it recorded
        // the Computer, and its answer is the same view a listing shows.
        paired: Some(true),
        // The connected daemon declares whether its display can be watched.
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        // A record does not bill time and does not drain; the view overlay
        // answers both from the Space's runtime.
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        // A newly paired machine has no recorded policy yet: the effective
        // policy is AskFirst until the owner's first lasting answer records
        // one, and a listing says the same.
        execution_policy: Some(neha::record::LocalExecutionPolicy::AskFirst),
        update_policy: None,
        path_style: Default::default(),
        sandboxed: None,
        home_bots: Vec::new(),
        granted_bots,
        ssh: None,
        ssh_status: None,
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
    };
    let result = json!(viewed_computer(
        &added,
        context.runtime(),
        context.links(),
        context.ssh(),
        context.worker(),
        context.compute_meter(),
    ));
    let appended = match append(
        context.store(),
        account.id,
        command_id,
        fingerprint.clone(),
        drafts,
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            // The record did not take the Computer, so the claim and its token
            // must not stay: the machine keeps polling pending and the User may
            // enter the code again. A release that also fails is healed by the
            // next start's reconciliation, which rolls back claims with no
            // record.
            if let Err(release) = context
                .identity()
                .release_pairing(account.id, computer)
                .await
            {
                tracing::error!(
                    target: "neha::computer",
                    event = "computer.pairing.release.failed",
                    computer_id = %computer,
                    error_message = scrub_error(&release.to_string()).as_str(),
                    "cannot release a pairing claim"
                );
            }
            return Err(error);
        }
    };
    drop(decisions);
    if appended.existing {
        // A replayed command already recorded its Computer; this claim cannot
        // be the one the record names, so give it back.
        let _ = context
            .identity()
            .release_pairing(account.id, computer)
            .await;
        return replay_owned_computer(context.store(), command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::internal("the recorded Computer add vanished"));
    }

    let mut events = appended.events;
    let committed = events.last().map(|event| event.seq);
    // A Space without a Hosted sandbox may already have offered Neha on its
    // default Local Computer; a first pairing through a code is another
    // trigger. The pairing already committed, so a failure here stays
    // non-fatal and the next connection retries it.
    match crate::commands::ensure_primary_bot(context, account).await {
        Ok(Some(offer)) => {
            events.extend(offer.events);
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                target: "neha::computer",
                event = "primary_bot.offer_failed",
                "the initial Bot offer failed after pairing a Local Computer: {error}"
            );
        }
    }

    Ok(Outcome {
        committed,
        result,
        queued: Vec::new(),
        events,
    })
}

/// Looks a pairing code up and claims it for this User.
///
/// Returns the machine's name and workspace and the Computer identifier the
/// command will record. A code that is unknown, expired, used, or out of tries
/// is refused with the same message so the caller learns nothing about it.
async fn approve_pairing(
    context: &CommandContext<'_>,
    account: &Account,
    code: &str,
) -> Result<(String, String, Id), ApiError> {
    let Some(PairingRequest {
        machine, workspace, ..
    }) = context
        .identity()
        .pairing_request(code)
        .await
        .map_err(identity_error)?
    else {
        return Err(invalid_pairing_code());
    };
    // A pairing started before the workspace rules existed may carry a root,
    // a relative path, or a UNC/device path. Refuse it here, before the claim
    // is reserved, so approving an old code writes no Computer or credential.
    let workspace = normalize_pairing_workspace(&workspace)?;
    let computer = Id::new();
    if !context
        .identity()
        .reserve_pairing(code, account.id, computer)
        .await
        .map_err(identity_error)?
    {
        return Err(invalid_pairing_code());
    }

    Ok((machine, workspace, computer))
}

/// Normalizes one pairing workspace and refuses roots, relative paths, UNC and
/// device paths, and control characters.
///
/// Both pairing paths share this rule: a pairing start stores the directory the
/// machine reports, and a code approved after an upgrade rechecks the stored
/// value before a Computer is recorded. The path is a machine-reported
/// directory, so its component names are kept exactly as written: a trailing
/// space on a POSIX path names its own folder.
pub(crate) fn normalize_pairing_workspace(workspace: &str) -> Result<String, ApiError> {
    let workspace = workspace.strip_prefix(r"\\?\").unwrap_or(workspace);
    let style = neha::folder::workspace_path_style(workspace);
    neha::folder::normalize_recorded_workspace_for(workspace, style).map_err(|error| {
        ApiError::invalid_argument(format!("the working directory {}", error.reason()))
    })
}

/// Returns the Computers a User owns, in creation order.
///
/// The state snapshot is taken before the credential query. Every pairing
/// publishes its finalized credential before it publishes the Computer's
/// record, so a Computer in this snapshot cannot be reported unpaired because
/// its pairing is still landing. A credential that is only reserved stays
/// unknown rather than being guessed as unpaired.
pub(crate) async fn list_computers(
    context: &CommandContext<'_>,
    owner: Id,
) -> Result<Outcome, ApiError> {
    let mut computers: Vec<ComputerView> = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computer_order
            .iter()
            .filter_map(|computer| state.computers.get(computer))
            .filter(|computer| computer.owner == owner)
            .map(|computer| {
                let mut view = viewed_computer(
                    computer,
                    context.runtime(),
                    context.links(),
                    context.ssh(),
                    context.worker(),
                    context.compute_meter(),
                );
                // A client cannot derive the consent its owner's past answer
                // implies, so the roster carries the policy the machine really
                // runs. The persisted record keeps the explicit choice.
                if view.kind == "local" {
                    view.execution_policy = Some(state.effective_local_execution_policy(&view));
                }
                fill_computer_roster(&state, &mut view, owner);
                view
            })
            .collect()
    };
    fill_paired_computers(context.identity(), &mut computers).await?;
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(computers).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Marks each Local Computer with this Space's pairing credential state.
///
/// `Identity::paired_computers` answers for the whole roster in one query and
/// leaves out a Computer whose only credential is still reserved; the omitted
/// value is reported as unknown, not as unpaired.
async fn fill_paired_computers(
    identity: &crate::identity::Identity,
    computers: &mut [ComputerView],
) -> Result<(), ApiError> {
    let local: Vec<Id> = computers
        .iter()
        .filter(|view| view.kind == "local")
        .map(|view| view.id)
        .collect();
    if local.is_empty() {
        return Ok(());
    }
    let paired = identity
        .paired_computers(&local)
        .await
        .map_err(identity_error)?;
    for view in computers.iter_mut().filter(|view| view.kind == "local") {
        view.paired = paired.get(&view.id).copied();
    }
    Ok(())
}

/// Returns the caller's paired Local Computer, earliest first.
pub(crate) fn local_computer(
    state: neha_record::state::StateRef<'_>,
    owner: Id,
) -> Result<Option<ComputerView>, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let local = state
        .computer_order
        .iter()
        .filter_map(|computer| state.computers.get(computer))
        .find(|view| view.owner == owner && view.kind == "local")
        .cloned();

    Ok(local)
}

/// Returns how many Bots use a Computer.
pub(crate) fn bots_on(state: &State, computer: Id) -> usize {
    state
        .bots
        .values()
        .filter(|bot| bot.computer == computer)
        .count()
}

/// The Bots that use one Computer, across Home Bots and granted Bots.
pub(crate) fn computer_users(state: &State, computer: Id) -> std::collections::HashSet<Id> {
    state
        .bots
        .values()
        .filter(|bot| bot.computer == computer)
        .map(|bot| bot.id)
        .chain(state.granted_bots(computer))
        .collect()
}

/// Fills the Bots a Computer's owner may see on one Computer.
///
/// Only the owner learns which Bots live there or may use it: the roster names
/// the owner's other machines and Bots, so a reader who is not the owner reads
/// no roster at all.
pub(crate) fn fill_computer_roster(state: &State, view: &mut ComputerView, viewer: Id) {
    if view.owner != viewer {
        view.home_bots.clear();
        view.granted_bots.clear();
        return;
    }
    let mut home: Vec<Id> = state
        .bots
        .values()
        .filter(|bot| bot.computer == view.id)
        .map(|bot| bot.id)
        .collect();
    home.sort_by_key(|id| id.to_string());
    view.home_bots = home;
    view.granted_bots = state.granted_bots(view.id);
}

fn invalid_pairing_code() -> ApiError {
    ApiError::invalid_argument("the pairing code is not valid or has expired")
}

fn rate_limited(message: &str) -> ApiError {
    ApiError::new(
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        neha::error::ErrorCode::RateLimited,
        message,
    )
}

/// Returns a recorded Computer add's outcome, but only to the account that
/// paired the Computer the answer names.
///
/// The receipt's actor is authoritative; a row written before it falls back to
/// the answer's `ComputerView.owner`, the account that paired it. A result
/// written before that check answered any caller, so it is refused rather than
/// replayed.
pub(super) async fn replay_owned_computer(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(record) = store.command(command_id).await.map_err(store_error)? else {
        return Ok(None);
    };
    let owner = recorded_actor(&record, |result| {
        result
            .get("owner")
            .and_then(Value::as_str)
            .and_then(|owner| owner.parse::<Id>().ok())
    })?;
    if owner != Some(account.id) {
        return Err(ApiError::not_found("no such Computer"));
    }
    if record.fingerprint != fingerprint {
        return Err(ApiError::idempotency_conflict(format!(
            "command {command_id} was reused with different parameters"
        )));
    }

    Ok(Some(existing_outcome(store, command_id, record).await?))
}
