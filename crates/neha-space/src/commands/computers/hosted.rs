//! Hosted and Local Computer construction, Desktop quotas, and creation.

use super::*;

/// Creates a Hosted Computer. A worker-backed deployment lets the Supervisor
/// create the Workspace root when it ensures the worker.
///
/// A Hosted Computer is the Space's isolated environment. Do not record one
/// on a machine where that environment cannot start: the User would get a Bot
/// that cannot work, and the record would outlive the failure.
fn new_hosted(
    context: &CommandContext<'_>,
    account: &Account,
    name: String,
    sharing: ComputerSharing,
    space: bool,
) -> Result<ComputerView, ApiError> {
    let computer = Id::new();
    let worker_backed = context.hosted.is_worker();
    let workspace = derived_hosted_workspace(context, computer)?;
    if !worker_backed && let Err(error) = std::fs::create_dir_all(&workspace) {
        return Err(ApiError::internal(format!(
            "cannot create the Computer workspace: {error}"
        )));
    }
    // A Shared Hosted Computer reserves one directory beside the Bot ones for
    // files more than one Bot uses. A worker grows its own volume instead. A
    // stray file with the name must not stop the Computer from starting: the
    // run start retries the directory anyway.
    if !worker_backed && sharing == ComputerSharing::Shared {
        let _ = std::fs::create_dir_all(workspace.join("shared"));
    }
    // A containerized Space uses a worker container as the isolation
    // boundary; it must not need bubblewrap in the Space image. The manager
    // creates the worker after the record commits, and that successful create
    // is also the Worker Workspace's writability probe.
    if !worker_backed {
        // Probe the sandbox in a directory of its own: the Workspace root may
        // already hold another Bot's links, which are not this Computer's test.
        let probe = workspace.join(".probe");
        let local = context
            .local_hosted
            .ok_or_else(|| ApiError::internal("this Space has no local sandbox root"))?;
        let probed = std::fs::create_dir_all(&probe).and_then(|()| {
            LocalRuntime::hosted_with_hidden(&probe, vec![local.root().to_path_buf()])
                .map(|_| ())
                .map_err(|error| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("this machine cannot provide an isolated Hosted Computer: {error}"),
                    )
                })
        });
        let _ = std::fs::remove_dir_all(&probe);
        if let Err(error) = probed {
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(ApiError::invalid_argument(format!(
                "{error}; pair a Local Computer and use `--computer local` instead"
            )));
        }
    }

    context
        .runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?
        .insert_hosted_workspace(computer, workspace.clone());

    Ok(ComputerView {
        id: computer,
        owner: account.id,
        kind: "hosted".to_owned(),
        online: !worker_backed,
        workspace: workspace.to_string_lossy().into_owned(),
        name,
        sharing,
        space,
        screen_geometry: None,
        // A Hosted Computer has no pairing credential.
        paired: None,
        // A record does not know how this Space runs Hosted Computers; the
        // view projection sets the Chat's screen capability.
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        mcp_servers: None,
        mcp_error: None,
        // The projection does not know a worker's phase; the view overlays it.
        asleep: false,
        starting: false,
        start_failed: None,
        restoring: None,
        // The projection does not bill or drain either; the view overlay
        // answers both from the Space's runtime.
        awake_since: None,
        draining_reason: None,
        // A Hosted Computer serves neither granted folders nor full access.
        supports_grants: false,
        supports_full_access: false,
        supports_cwd: false,
        execution_policy: None,
        path_style: Default::default(),
        // A Hosted Computer always runs in the Space's own sandbox.
        sandboxed: Some(true),
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
    })
}

/// Returns the event that records a new Hosted Computer.
fn computer_created(owner: Id, view: &ComputerView) -> EventDraft {
    EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(owner),
        json!({
            "computer": view.id,
            "owner": view.owner,
            "kind": view.kind,
            "workspace": view.workspace,
            "name": view.name,
            "sharing": view.sharing,
            "space": view.space,
        }),
    )
}

/// Creates a fresh exclusive Hosted Computer for one Bot.
pub(crate) fn fresh_hosted(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<(ComputerView, EventDraft), ApiError> {
    check_desktop_quota(context, account)?;
    let view = new_hosted(
        context,
        account,
        "Computer".to_owned(),
        ComputerSharing::Exclusive,
        false,
    )?;
    let draft = computer_created(account.id, &view);
    Ok((view, draft))
}

/// How many Desktops a worker's limits allow, and how many are taken.
pub(crate) struct DesktopUsage {
    pub(crate) user_limit: u32,
    pub(crate) space_limit: u32,
    pub(crate) user_used: u32,
    pub(crate) space_used: u32,
}

/// Counts the Desktops one User and the whole Space hold against a worker's
/// limits.
///
/// A Desktop is a Hosted Computer the Space provides rather than the Space
/// Computer every User receives; one rule decides what counts against the
/// quota for the capabilities a client reads and for the refusal that stops
/// a creation.
pub(crate) fn desktop_usage(state: &State, defaults: (u32, u32), owner: Id) -> DesktopUsage {
    let (user_limit, space_limit) = state.desktop_limits(defaults);
    let mut user_used = 0;
    let mut space_used = 0;
    for computer in state.computers.values() {
        if computer.kind == "hosted" && !computer.space {
            space_used += 1;
            if computer.owner == owner {
                user_used += 1;
            }
        }
    }
    DesktopUsage {
        user_limit,
        space_limit,
        user_used,
        space_used,
    }
}

/// Checks the Space's Desktop quota before a non-space Hosted Computer is made.
///
/// Only a worker-backed Space creates Desktops; a process-local Hosted
/// Computer is not listed as one and its creation keeps no quota.
fn check_desktop_quota(context: &CommandContext<'_>, account: &Account) -> Result<(), ApiError> {
    let Some(worker) = context.worker else {
        return Ok(());
    };
    let usage = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        desktop_usage(&state, worker.limits(), account.id)
    };
    if usage.user_used >= usage.user_limit {
        return Err(ApiError::quota(format!(
            "this User may have {} Desktops",
            usage.user_limit
        )));
    }
    if usage.space_used >= usage.space_limit {
        return Err(ApiError::quota(format!(
            "this Space may have {} Desktops",
            usage.space_limit
        )));
    }
    Ok(())
}

/// Returns a User's Space Computer, creating it on first use.
pub(crate) fn ensure_space_computer(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<(ComputerView, Option<EventDraft>), ApiError> {
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(view) = state
            .computers
            .values()
            .find(|view| view.owner == account.id && view.space)
        {
            let mut view = view.clone();
            if view.kind == "hosted" {
                // Hot workspace is only the N-1 recorded value, not an
                // authority. Keep the startup-derived runtime root, or heal a
                // missing entry from the same deployment rules.
                view.workspace = hosted_workspace(context, view.id)?
                    .to_string_lossy()
                    .into_owned();
            }
            return Ok((view, None));
        }
    }
    let view = new_hosted(
        context,
        account,
        "Space Computer".to_owned(),
        ComputerSharing::Shared,
        true,
    )?;
    let draft = computer_created(account.id, &view);
    Ok((view, Some(draft)))
}

/// Returns whether this Space can create a Hosted Computer right now.
///
/// A Worker-backed Space can. A process-local backend must pass the same
/// sandbox probe a create would; the probe uses a throwaway directory and
/// records nothing.
pub(crate) fn hosted_computer_available(context: &CommandContext<'_>) -> bool {
    if context.hosted.is_worker() {
        return true;
    }
    if !context.hosted.is_local() {
        return false;
    }
    let Some(local) = context.local_hosted else {
        return false;
    };
    let probe = local.root().join(format!(".hosted-probe-{}", Id::new()));
    let available = std::fs::create_dir_all(&probe).is_ok()
        && LocalRuntime::hosted_with_hidden(&probe, vec![local.root().to_path_buf()]).is_ok();
    let _ = std::fs::remove_dir_all(&probe);
    available
}

/// Returns the Computer the initial Bot offer places Neha on.
///
/// A Space that can provide a Hosted Computer creates one. Otherwise the
/// User's paired Local Computer is the default. A Local Deployment whose Owner
/// has not paired one yet records this machine as its default Local Computer
/// instead: the record lets Neha's Chat start, while its Computer tools answer
/// offline until a daemon pairs through the local ticket.
///
/// An Owner that already has a Space Computer never receives a second one: a
/// Hosted default whose backend is offline only lends an already paired Local
/// Computer to the offer, or the offer fails until the backend returns.
///
/// A genuine internal error is not a missing sandbox: it stays an error rather
/// than silently choosing a different machine.
pub(crate) fn offer_computer(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<(ComputerView, Option<EventDraft>), ApiError> {
    match ensure_space_computer(context, account) {
        Ok(resolved) => Ok(resolved),
        Err(hosted_error) if hosted_error.code() != ErrorCode::Internal => {
            let has_space = {
                let state = context
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state
                    .computers
                    .values()
                    .any(|view| view.owner == account.id && view.space)
            };
            if let Some(local) = usable_local_computer(context.state, account.id)? {
                return Ok((local, None));
            }
            if has_space {
                return Err(hosted_error);
            }
            match default_local_computer(context, account) {
                Some(view) => {
                    let draft = computer_created(account.id, &view);
                    Ok((view, Some(draft)))
                }
                None => Err(hosted_error),
            }
        }
        Err(error) => Err(error),
    }
}

/// Returns the earliest paired Local Computer the User can place a Bot on.
fn usable_local_computer(
    state: neha_record::state::StateRef<'_>,
    owner: Id,
) -> Result<Option<ComputerView>, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let local = state
        .computer_order
        .iter()
        .filter_map(|computer| state.computers.get(computer))
        .find(|view| {
            view.owner == owner
                && view.kind == "local"
                && (view.sharing == ComputerSharing::Shared
                    || computer_users(&state, view.id).is_empty())
        })
        .cloned();
    Ok(local)
}

/// Returns the Owner's default Local Computer when this Space runs on their
/// machine and cannot provide a Hosted one.
///
/// The record is enough for a Chat; the local ticket pairs a daemon to this
/// same Computer later. A Member whose machine is elsewhere gets no record:
/// naming this machine as their Computer would be false.
fn default_local_computer(context: &CommandContext<'_>, account: &Account) -> Option<ComputerView> {
    if context.deployment != crate::config::DeploymentMode::Local || !account.role.owns() {
        return None;
    }
    Some(ComputerView {
        id: Id::new(),
        owner: account.id,
        kind: "local".to_owned(),
        online: false,
        workspace: String::new(),
        name: "This computer".to_owned(),
        sharing: ComputerSharing::Shared,
        space: true,
        screen_geometry: None,
        // The record is enough for a Chat; a local ticket pairs a daemon
        // later. No command may infer the credential state from this view.
        paired: None,
        // A daemon declares its display capabilities when it pairs.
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
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        // A newly paired machine has no recorded policy yet: the effective
        // policy is AskFirst until the owner's first lasting answer records
        // one, and a listing says the same.
        execution_policy: Some(neha::record::LocalExecutionPolicy::AskFirst),
        path_style: Default::default(),
        sandboxed: None,
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
    })
}

/// Derives a Hosted Workspace from the current deployment, never from Hot.
pub(super) fn derived_hosted_workspace(
    context: &CommandContext<'_>,
    computer: Id,
) -> Result<PathBuf, ApiError> {
    if context.hosted.is_worker() {
        Ok(PathBuf::from(crate::space::workers::workspace_path(
            Some(context.space_id),
            computer,
        )))
    } else {
        // A Hosted Computer's Workspace exists only in its backend. With no
        // worker runtime and no process-local sandbox there is no path this
        // process may name, delete, or clear.
        Ok(context
            .local_hosted
            .ok_or_else(|| {
                ApiError::unavailable("the container backend is offline; retry once it returns")
            })?
            .workspace_dir(computer))
    }
}

/// Returns the authoritative runtime root, healing a missing entry safely.
pub(crate) fn hosted_workspace(
    context: &CommandContext<'_>,
    computer: Id,
) -> Result<PathBuf, ApiError> {
    let mut runtime = context
        .runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?;
    if let Some(workspace) = runtime.hosted_workspace(computer) {
        return Ok(workspace.clone());
    }
    let workspace = derived_hosted_workspace(context, computer)?;
    runtime.insert_hosted_workspace(computer, workspace.clone());
    Ok(workspace)
}

/// Rolls back the runtime root installed before a Hosted create commits.
pub(crate) fn discard_hosted_workspace(context: &CommandContext<'_>, computer: Id) {
    if let Ok(mut runtime) = context.runtime.lock() {
        runtime.remove_hosted_workspace(computer);
    }
}

/// Creates a Hosted Computer the owner names.
pub(crate) async fn computer_create(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerCreate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Serialize with Bot creation and moves, so the quota count and the new
    // Computer cannot race another one.
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let name = arguments.name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Computer needs a name"));
    }
    if name.chars().count() > 64 {
        return Err(ApiError::invalid_argument(
            "a Computer name is at most 64 characters",
        ));
    }
    check_desktop_quota(context, account)?;
    let view = new_hosted(context, account, name, arguments.sharing, false)?;
    let workspace = std::path::PathBuf::from(&view.workspace);
    let result = json!(viewed_computer(
        &view,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let draft = computer_created(account.id, &view);
    #[cfg(test)]
    pause_hosted_create_before_append(command_id).await;
    let appended = match append(
        context.store,
        command_id,
        fingerprint.clone(),
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            discard_hosted_workspace(context, view.id);
            if !context.hosted.is_worker() {
                let _ = std::fs::remove_dir_all(&workspace);
            }
            return Err(error);
        }
    };
    if appended.existing {
        discard_hosted_workspace(context, view.id);
        if !context.hosted.is_worker() {
            let _ = std::fs::remove_dir_all(&workspace);
        }
        return replay_owned_computer(context.store, command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::not_found("no such Computer"));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
