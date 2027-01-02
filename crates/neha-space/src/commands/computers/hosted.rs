//! Hosted and Local Computer construction, Desktop quotas, and creation.

use super::*;

/// Creates a Hosted Computer. A worker-backed deployment lets the Supervisor
/// create the Workspace root when it ensures the worker.
///
/// A Hosted Computer is the Space's isolated environment. Do not record one
/// on a machine where that environment cannot start: the User would get a Bot
/// that cannot work, and the record would outlive the failure.
fn new_hosted(
    context: &crate::commands::WorkspaceEnv<'_>,
    account: &Account,
    name: String,
    sharing: ComputerSharing,
    space: bool,
) -> Result<ComputerView, ApiError> {
    let computer = Id::new();
    let worker_backed = context.computers.hosted.is_worker();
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
            .computers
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
        .computers
        .runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?
        .insert_hosted_workspace(computer, workspace.clone());

    Ok(ComputerView {
        id: computer,
        owner: account.id,
        kind: "hosted".to_owned(),
        online: !worker_backed,
        working_dir: workspace.to_string_lossy().into_owned(),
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
        queued: None,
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
        app_grants: Vec::new(),
        require_foreground_consent: None,
        update_policy: None,
        path_style: Default::default(),
        // A Hosted Computer always runs in the Space's own sandbox.
        sandboxed: Some(true),
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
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
            "workspace": view.working_dir,
            "name": view.name,
            "sharing": view.sharing,
            "space": view.space,
        }),
    )
}

/// Creates a fresh exclusive Hosted Computer for one Bot.
pub(crate) fn fresh_hosted(
    context: &crate::commands::WorkspaceEnv<'_>,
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
/// limits and the deployment's optional platform ceilings.
///
/// A Desktop is a Hosted Computer the Space provides rather than the Space
/// Computer every User receives; one rule decides what counts against the
/// quota for the capabilities a client reads and for the refusal that stops
/// a creation.
pub(crate) fn desktop_usage(
    state: &State,
    defaults: (u32, u32),
    ceilings: (Option<u32>, Option<u32>),
    owner: Id,
) -> DesktopUsage {
    let (user_limit, space_limit) = state.desktop_limits(defaults);
    let (max_user, max_space) = ceilings;
    let (user_limit, space_limit) = if max_user.is_none() && max_space.is_none() {
        (user_limit, space_limit)
    } else {
        let space_limit = max_space.map_or(space_limit, |max| space_limit.min(max));
        let user_limit = max_user
            .map_or(user_limit, |max| user_limit.min(max))
            .min(space_limit);
        (user_limit, space_limit)
    };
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
fn check_desktop_quota(
    context: &crate::commands::WorkspaceEnv<'_>,
    account: &Account,
) -> Result<(), ApiError> {
    let Some(worker) = context.computers.worker.map(AsRef::as_ref) else {
        return Ok(());
    };
    let usage = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        desktop_usage(&state, worker.limits(), worker.limit_ceilings(), account.id)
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
    context: &crate::commands::WorkspaceEnv<'_>,
    account: &Account,
) -> Result<(ComputerView, Option<EventDraft>), ApiError> {
    {
        let state = context
            .core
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
                view.working_dir = hosted_workspace(context, view.id)?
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
    context: &crate::commands::WorkspaceEnv<'_>,
    account: &Account,
) -> Result<(ComputerView, Option<EventDraft>), ApiError> {
    match ensure_space_computer(context, account) {
        Ok(resolved) => Ok(resolved),
        Err(hosted_error) if hosted_error.code() != ErrorCode::Internal => {
            let has_space = {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state
                    .computers
                    .values()
                    .any(|view| view.owner == account.id && view.space)
            };
            if let Some(local) = usable_local_computer(context.core.state, account.id)? {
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
fn default_local_computer(
    context: &crate::commands::WorkspaceEnv<'_>,
    account: &Account,
) -> Option<ComputerView> {
    if context.core.deployment != crate::config::DeploymentMode::Local || !account.role.owns() {
        return None;
    }
    Some(ComputerView {
        id: Id::new(),
        owner: account.id,
        kind: "local".to_owned(),
        online: false,
        working_dir: String::new(),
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
        queued: None,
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
        app_grants: Vec::new(),
        require_foreground_consent: None,
        update_policy: None,
        path_style: Default::default(),
        sandboxed: None,
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    })
}

/// Derives a Hosted Workspace from the current deployment, never from Hot.
pub(super) fn derived_hosted_workspace(
    context: &crate::commands::WorkspaceEnv<'_>,
    computer: Id,
) -> Result<PathBuf, ApiError> {
    if context.computers.hosted.is_worker() {
        Ok(PathBuf::from(crate::workers::workspace_path(
            Some(context.core.space_id),
            computer,
        )))
    } else {
        // A Hosted Computer's Workspace exists only in its backend. With no
        // worker runtime and no process-local sandbox there is no path this
        // process may name, delete, or clear.
        Ok(context
            .computers
            .local_hosted
            .ok_or_else(|| {
                ApiError::unavailable("the container backend is offline; retry once it returns")
            })?
            .workspace_dir(computer))
    }
}

/// Returns the authoritative runtime root, healing a missing entry safely.
pub(crate) fn hosted_workspace(
    context: &crate::commands::WorkspaceEnv<'_>,
    computer: Id,
) -> Result<PathBuf, ApiError> {
    let mut runtime = context
        .computers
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
pub(crate) fn discard_hosted_workspace(context: &crate::commands::WorkspaceEnv<'_>, computer: Id) {
    if let Ok(mut runtime) = context.computers.runtime.lock() {
        runtime.remove_hosted_workspace(computer);
    }
}

/// Creates a Hosted Computer the owner names.
pub(crate) async fn computer_create(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerCreate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Serialize with Bot creation and moves, so the quota count and the new
    // Computer cannot race another one.
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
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
    check_desktop_quota(&context.workspace(), account)?;
    let view = new_hosted(
        &context.workspace(),
        account,
        name,
        arguments.sharing,
        false,
    )?;
    let workspace = std::path::PathBuf::from(&view.working_dir);
    let result = serde_json::to_value(viewed_computer(
        &view,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let draft = computer_created(account.id, &view);
    #[cfg(test)]
    pause_hosted_create_before_append(command_id).await;
    let appended = match append(
        context.core.store,
        account.id,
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
            discard_hosted_workspace(&context.workspace(), view.id);
            if !context.computers.hosted.is_worker() {
                let _ = std::fs::remove_dir_all(&workspace);
            }
            return Err(error);
        }
    };
    if appended.existing {
        discard_hosted_workspace(&context.workspace(), view.id);
        if !context.computers.hosted.is_worker() {
            let _ = std::fs::remove_dir_all(&workspace);
        }
        return replay_owned_computer(context.core.store, command_id, &fingerprint, account)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn computer(owner: Id, kind: &str, space: bool) -> ComputerView {
        serde_json::from_value(json!({
            "id": Id::new(),
            "owner": owner,
            "kind": kind,
            "online": false,
            "workspace": "",
            "name": "Test",
            "sharing": "shared",
            "space": space,
        }))
        .unwrap()
    }

    #[test]
    fn desktop_usage_clamps_historical_quotas_without_removing_computers() {
        let owner = Id::new();
        let other = Id::new();
        let mut state = State::default();
        state.desktop_quotas = Some((4, 8));
        for view in [
            computer(owner, "hosted", false),
            computer(owner, "hosted", false),
            computer(other, "hosted", false),
            computer(owner, "hosted", true),
            computer(owner, "local", false),
        ] {
            state.computers.insert(view.id, view);
        }

        let unchanged = desktop_usage(&state, (3, 10), (None, None), owner);
        assert_eq!((unchanged.user_limit, unchanged.space_limit), (4, 8));
        assert_eq!((unchanged.user_used, unchanged.space_used), (2, 3));

        let capped = desktop_usage(&state, (3, 10), (Some(2), Some(5)), owner);
        assert_eq!((capped.user_limit, capped.space_limit), (2, 5));
        assert_eq!((capped.user_used, capped.space_used), (2, 3));

        // A per-Space ceiling supplies the implicit per-User ceiling too.
        let space_capped = desktop_usage(&state, (3, 10), (Some(3), Some(3)), owner);
        assert_eq!((space_capped.user_limit, space_capped.space_limit), (3, 3));
        assert_eq!(state.computers.len(), 5);
    }

    #[tokio::test]
    async fn a_lowered_platform_ceiling_blocks_new_desktops_but_keeps_existing_computers() {
        use std::time::Duration;

        use crate::commands::fixtures::TestSpace;
        use crate::identity::Account;
        use crate::workers::{WorkerConfig, WorkerRuntime};

        let space = TestSpace::open().await;
        let owner = Id::new();
        space
            .record(
                Id::new(),
                "owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({}),
            )
            .await;
        // Write the historical state directly: an older deployment allowed
        // this quota before the platform ceiling was introduced.
        space
            .record(
                Id::new(),
                "historical-quotas",
                vec![EventDraft::new(
                    EventKind::SpaceQuotasUpdated,
                    Author::User(owner),
                    json!({"hosted_computers_per_user": 3, "hosted_computers_per_space": 10}),
                )],
                json!({}),
            )
            .await;
        let existing = computer(owner, "hosted", false);
        space
            .record(
                Id::new(),
                "existing-computer",
                vec![computer_created(owner, &existing)],
                json!({}),
            )
            .await;
        let runtime = WorkerRuntime::new(
            WorkerConfig::for_test(
                "http://127.0.0.1:9",
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )
            .with_desktop_limits(1, 2)
            .with_desktop_limit_ceilings(Some(1), Some(2)),
        )
        .unwrap();
        let context = space.context_with_worker(&runtime);
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };

        let error = check_desktop_quota(&context.workspace_env(), &account).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Quota);
        assert!(error.message().contains('1'), "{error}");
        assert!(
            space
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&existing.id)
        );
    }
}
