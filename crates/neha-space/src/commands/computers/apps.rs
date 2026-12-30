//! Owner-only per-application consent and foreground policy for Local Computers.

use neha::record::MAX_APP_ID_CHARS;

use super::*;

/// Reads one Local Computer through its owner's eyes, hiding a foreign or
/// non-Local target as missing.
fn owner_local_computer(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
) -> Result<ComputerView, ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let view = state
        .computers
        .get(&computer)
        .filter(|view| view.kind == "local" && view.owner == account.id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Computer"))?;
    Ok(view)
}

/// Refuses policy writes while older Record readers cannot replay schema 82.
async fn require_app_policy_writable(context: &ComputersEnv<'_>) -> Result<(), ApiError> {
    check_app_policy_writable(
        context
            .core
            .store
            .computer_app_policy_writable()
            .await
            .map_err(store_error)?,
    )
}

/// The deterministic reader-floor refusal shared by both application commands.
fn check_app_policy_writable(writable: bool) -> Result<(), ApiError> {
    if writable {
        return Ok(());
    }
    Err(ApiError::unavailable(
        "this Space is mid-upgrade; finish migrate-schema --contract before changing application permissions",
    ))
}

/// The owner's view used as both the command result and its recorded answer.
fn owner_view(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: &ComputerView,
) -> ComputerView {
    viewed_computer_for(
        computer,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
        account.id,
        account.id,
    )
}

/// Validates one canonical application id at the command boundary.
fn validate_app_id(raw: &str) -> Result<String, ApiError> {
    let app_id = raw.trim().to_owned();
    if app_id.is_empty()
        || app_id.chars().count() > MAX_APP_ID_CHARS
        || app_id.chars().any(char::is_control)
    {
        return Err(ApiError::invalid_argument(format!(
            "an application id must be 1 to {MAX_APP_ID_CHARS} characters without control characters"
        )));
    }
    Ok(app_id)
}

/// Withdraws one application's standing grant from a Local Computer.
///
/// The operation is idempotent: an application with no grant changes nothing,
/// but the command still records and returns the owner's current Computer view.
pub(crate) async fn computer_app_grant_revoke(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    app_id: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let app_id = validate_app_id(&app_id)?;
    let current = owner_local_computer(context, account, computer)?;
    require_app_policy_writable(context).await?;
    let mut updated = current.clone();
    updated.app_grants.retain(|grant| grant.app_id != app_id);
    let changed = updated.app_grants.len() != current.app_grants.len();
    let result =
        serde_json::to_value(owner_view(context, account, &updated)).map_err(json_error)?;
    if !changed {
        context
            .core
            .store
            .record_command_result(command_id, fingerprint.clone(), account.id, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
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
    let draft = EventDraft::new(
        EventKind::ComputerAppGrantRevoked,
        Author::User(account.id),
        serde_json::to_value(neha::record::ComputerAppGrantRevoked { computer, app_id })
            .map_err(json_error)?,
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: serde_json::to_value(owner_view(context, account, &updated)).map_err(json_error)?,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Chooses whether an allowed application must ask before taking focus.
///
/// Repeating the current value records no duplicate policy event.
pub(crate) async fn computer_app_foreground_policy_set(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    require_foreground_consent: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let current = owner_local_computer(context, account, computer)?;
    require_app_policy_writable(context).await?;
    let changed = current.require_foreground_consent != Some(require_foreground_consent);
    let mut updated = current.clone();
    updated.require_foreground_consent = Some(require_foreground_consent);
    let result =
        serde_json::to_value(owner_view(context, account, &updated)).map_err(json_error)?;
    if !changed {
        context
            .core
            .store
            .record_command_result(command_id, fingerprint.clone(), account.id, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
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
    let draft = EventDraft::new(
        EventKind::ComputerAppForegroundPolicySet,
        Author::User(account.id),
        serde_json::to_value(neha::record::ComputerAppForegroundPolicySet {
            computer,
            require_foreground_consent,
        })
        .map_err(json_error)?,
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: serde_json::to_value(owner_view(context, account, &updated)).map_err(json_error)?,
        queued: Vec::new(),
        events: appended.events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_policy_gate_refuses_application_writes_clearly() {
        check_app_policy_writable(true).expect("a current reader floor accepts policy writes");
        let error = check_app_policy_writable(false).expect_err("an old reader floor refuses");
        assert_eq!(error.code(), neha::error::ErrorCode::Unavailable);
        assert!(error.message().contains("migrate-schema --contract"));
    }
}
