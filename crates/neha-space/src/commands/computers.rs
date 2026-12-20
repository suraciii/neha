//! The commands that pair, create, configure, and retire Computers.
//!
//! This family owns the Computer views clients read, the Workspace and
//! Desktop lifecycle, pairing and device admission, and the quota that
//! keeps a worker-backed Space within its Desktop limits. Bot creation and
//! movement call the same helpers so a Computer is never assembled under
//! two different rule sets.

use std::path::PathBuf;
use std::sync::Arc;

use neha::diagnostics::scrub_error;
use neha::error::ErrorCode;
use neha::record::{ComputerSharing, ScreenGeometry, SshAuthKind, SshComputerConfig};

use crate::computer_link::{AccessCapabilities, Answer, ComputerLink, SCREEN_GEOMETRY_TIMEOUT};
use crate::error::identity_error;
use crate::identity::PairingRequest;
use crate::secrets::SshSecret;
use crate::workers::WorkerPhase;
use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};
use neha_ssh::{SshPool, SshProbeInput, SshStatus};

use super::*;

/// One test's hold on a step of an SSH Computer command.
#[cfg(test)]
type SshPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);
#[cfg(test)]
static SSH_PROBE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, SshPause>>> =
    std::sync::Mutex::new(None);
#[cfg(test)]
static SSH_UPDATE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, SshPause>>> =
    std::sync::Mutex::new(None);
#[cfg(test)]
static GEOMETRY_PRECHECK_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, SshPause>>> =
    std::sync::Mutex::new(None);

/// Pauses one saved Computer's probe after its settings are cloned and before
/// its stored credential is read.
#[cfg(test)]
pub(crate) fn pause_ssh_probe_before_credential_for_test(computer: Id) -> SshPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    SSH_PROBE_PAUSES
        .lock()
        .expect("SSH probe pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(computer, pause.clone());
    pause
}

#[cfg(test)]
async fn pause_ssh_probe_before_credential(computer: Id) {
    let pause = SSH_PROBE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&computer)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses one update after its eviction and before its append lands.
#[cfg(test)]
pub(crate) fn pause_ssh_update_before_append_for_test(command: Id) -> SshPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    SSH_UPDATE_PAUSES
        .lock()
        .expect("SSH update pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(command, pause.clone());
    pause
}

#[cfg(test)]
async fn pause_ssh_update_before_append(command: Id) {
    let pause = SSH_UPDATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses one Computer update after its read-only precheck and before it takes
/// the geometry gate, so a test can interleave a concurrent change.
#[cfg(test)]
pub(crate) fn pause_geometry_precheck_for_test(command: Id) -> SshPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    GEOMETRY_PRECHECK_PAUSES
        .lock()
        .expect("geometry precheck pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(command, pause.clone());
    pause
}

#[cfg(test)]
async fn pause_geometry_precheck(command: Id) {
    let pause = GEOMETRY_PRECHECK_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Adds a real Computer a User paired, and returns it as a client sees it.
pub(crate) async fn computer_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    code: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Take the attempt's place before any lookup: two connections cannot both
    // read a count below the limit and then both proceed.
    if !context.pairings.lock().await.reserve(account.id) {
        return Err(rate_limited(
            "too many pairing attempts; wait a minute and try again",
        ));
    }
    // Only a refused code stays counted as a failure; a successful approval,
    // or a lookup that failed for a reason the User did not cause, frees the
    // place at once.
    let (machine, workspace, computer) = match approve_pairing(context, account, &code).await {
        Ok(approved) => {
            context.pairings.lock().await.settle(account.id, false);
            approved
        }
        Err(error) => {
            let failed = error.code() == ErrorCode::InvalidArgument;
            context.pairings.lock().await.settle(account.id, failed);
            return Err(error);
        }
    };

    // The reserve wrote this machine's token row, unfinalized. Finalize it
    // before the record: only when the token is final may the Space publish a
    // Computer, so a success result is only ever recorded with a token the
    // machine can authenticate with. A failure here leaves no record and the
    // claim is given back.
    match context
        .identity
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
            let _ = context.identity.release_pairing(account.id, computer).await;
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
            let _ = context.identity.release_pairing(account.id, computer).await;
            return Err(identity_error(error));
        }
    }

    // A User who already has a Primary Bot on another Computer grants it this
    // new one in the same append, so the Bot can use the machine as soon as it
    // appears in the Computer list. The decisions lock holds that Primary Bot
    // choice still from the read through the append: a concurrent Primary
    // switch or Bot deletion must not point the grant at a Bot that no longer
    // qualifies, nor fail the pairing after the claim was finalized.
    let decisions = context.locks.approvals().await;
    let primary = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.primary_bot(account.id).filter(|bot| {
            state
                .bots
                .get(bot)
                .is_some_and(|view| view.computer != computer)
        })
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
        workspace,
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
        path_style: Default::default(),
        sandboxed: None,
        home_bots: Vec::new(),
        granted_bots,
        ssh: None,
        ssh_status: None,
    };
    let result = json!(viewed_computer(
        &added,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let appended = match append(
        context.store,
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
            if let Err(release) = context.identity.release_pairing(account.id, computer).await {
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
        let _ = context.identity.release_pairing(account.id, computer).await;
        return replay_owned_computer(context.store, command_id, &fingerprint, account)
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
        .identity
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
        .identity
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
    neha::folder::normalize_recorded_workspace_for(workspace, style)
        .map_err(|error| ApiError::invalid_argument(format!("the workspace {}", error.reason())))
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
            .state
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
                    context.runtime,
                    context.links,
                    context.ssh,
                    context.worker,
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
    fill_paired_computers(context.identity, &mut computers).await?;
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
    pub(super) user_limit: u32,
    pub(super) space_limit: u32,
    pub(super) user_used: u32,
    pub(super) space_used: u32,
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
fn derived_hosted_workspace(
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

/// Dials an SSH host once and reports what it learned.
pub(crate) async fn computer_ssh_probe(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: ComputerSshProbe,
) -> Result<Outcome, ApiError> {
    let ComputerSshProbe {
        computer,
        mut host,
        mut port,
        mut username,
        auth,
        mut host_key_fingerprint,
    } = arguments;
    let provided = match auth {
        Some(auth) => Some(neha_ssh::secret_from_input(&auth).map_err(ApiError::invalid_argument)?),
        None => None,
    };
    let mut expected_generation = None;
    let secret = if let Some(computer) = computer {
        // The recorded settings and the stored credential are one snapshot,
        // read under the pool's change barrier. Without it an update could
        // land between the two reads, and this probe would dial the old host
        // with the new password. The generation comes back with the snapshot
        // so a result that arrives after a change never overwrites the newer
        // status.
        let use_stored = provided.is_none();
        let ((recorded, stored), generation) = context
            .ssh
            .consistent(computer, || async {
                let recorded = {
                    let state = context
                        .state
                        .read()
                        .map_err(|_| "the Space state is locked".to_owned())?;
                    let view = state.computers.get(&computer).ok_or_else(|| {
                        "the Computer is not one of your SSH Computers".to_owned()
                    })?;
                    if view.owner != account.id || view.kind != "ssh" {
                        return Err("the Computer is not one of your SSH Computers".to_owned());
                    }
                    view.ssh.clone().ok_or_else(|| {
                        "an SSH Computer records its connection settings".to_owned()
                    })?
                };
                // A test pauses here, after the settings are cloned and
                // before the credential is read, to interleave a change.
                #[cfg(test)]
                pause_ssh_probe_before_credential(computer).await;
                let stored = if use_stored {
                    Some(
                        context
                            .secrets
                            .ssh_credential(computer)
                            .await
                            .map_err(|_| "cannot read the SSH credential".to_owned())?
                            .ok_or_else(|| {
                                "this SSH Computer has no stored credential".to_owned()
                            })?,
                    )
                } else {
                    None
                };

                Ok((recorded, stored))
            })
            .await
            .map_err(ApiError::invalid_argument)?;
        expected_generation = Some(generation);
        // A saved Computer is always tested against its recorded host key: a
        // caller cannot point a stored credential at a host that presents
        // another key.
        if host_key_fingerprint
            .as_deref()
            .is_some_and(|requested| requested != recorded.host_key_fingerprint.as_str())
        {
            return Err(ApiError::invalid_argument(
                "re-testing a saved SSH Computer uses its saved host key fingerprint",
            ));
        }
        // Re-testing a recorded Computer reads what the record holds: the
        // caller does not have to repeat the endpoint, the pin, or the
        // credential.
        host = recorded.host.clone();
        port = recorded.port;
        username = recorded.username.clone();
        host_key_fingerprint = Some(recorded.host_key_fingerprint.clone());
        provided.or(stored)
    } else {
        provided
    };
    if let Some(fingerprint) = host_key_fingerprint.as_deref() {
        neha_ssh::validate_settings(&host, port, &username, fingerprint)
            .map_err(ApiError::invalid_argument)?;
    }
    let result = context
        .ssh
        .probe(
            computer,
            expected_generation,
            SshProbeInput {
                host: &host,
                port,
                username: &username,
                auth: secret.as_ref(),
                host_key_fingerprint: host_key_fingerprint.as_deref(),
            },
        )
        .await
        .map_err(ApiError::invalid_argument)?;
    // The answer carries what this process last observed of the Computer, so
    // an open view refreshes now instead of at its next poll.
    if let Some(computer) = computer {
        context.links.notify_change(computer);
    }

    Ok(Outcome {
        committed: None,
        result: json!(result),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The most SSH Computers one User may own.
const MAX_SSH_COMPUTERS_PER_USER: usize = 20;

/// How long a Local Computer's daemon has to acknowledge a working-directory
/// change.
const WORKSPACE_CHANGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Returns which credential signs in to a Computer.
fn ssh_auth_kind(secret: &SshSecret) -> SshAuthKind {
    match secret {
        SshSecret::PrivateKey { .. } => SshAuthKind::PrivateKey,
        SshSecret::Password { .. } => SshAuthKind::Password,
    }
}

/// Completes a handshake with a host and confirms it presents the pinned key.
///
/// A create and a changed endpoint pass this check before anything is
/// recorded. It sends no credential, so a host that presents another key never
/// sees one. An unreachable host and a different key are both refused.
async fn confirm_host_key(
    context: &CommandContext<'_>,
    host: &str,
    port: u16,
    username: &str,
    host_key_fingerprint: &str,
) -> Result<(), ApiError> {
    let result = context
        .ssh
        .probe(
            None,
            None,
            SshProbeInput {
                host,
                port,
                username,
                auth: None,
                host_key_fingerprint: Some(host_key_fingerprint),
            },
        )
        .await
        .map_err(ApiError::invalid_argument)?;
    if !result.reachable {
        return Err(ApiError::invalid_argument(
            result
                .error
                .unwrap_or_else(|| format!("cannot reach {host}")),
        ));
    }
    if let Some(reason) = result.error {
        // The observed fingerprint is the one that was pinned whenever the
        // handshake succeeded: the failure came later, while asking for the
        // sign-in methods or their SFTP check. Reporting it as a mismatch would
        // claim the host presented another key, so the original reason stands.
        return Err(ApiError::invalid_argument(
            match result.host_key_fingerprint {
                Some(actual) if actual != host_key_fingerprint => {
                    format!("the host presented {actual}, not the confirmed {host_key_fingerprint}")
                }
                _ => reason,
            },
        ));
    }

    Ok(())
}

/// Normalizes one SSH Computer's default remote directory.
///
/// An empty value means the login directory. A non-empty value is a POSIX
/// absolute path with no control characters, `..`, unsafe component, or
/// unbounded length; the normalized spelling is what the record keeps.
pub(crate) use neha_bot::run::ssh_plan::normalize_ssh_workspace;
/// Creates an SSH Computer and seals its credential beside the Record.
pub(crate) async fn computer_ssh_create(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshCreate,
) -> Result<Outcome, ApiError> {
    computer_ssh_create_inner(
        context,
        account,
        command_id,
        fingerprint,
        arguments,
        None,
        true,
    )
    .await
}

/// Creates an SSH Computer after the caller already probed and confirmed the
/// pinned host key.
///
/// The management tool performs its policy, address, and credential probes
/// before taking the global locks; this entry point keeps only the local
/// validation and the atomic append under them. When `drop_credential` names
/// a one-off Vault entry, the Computer and the `VaultRemoved` event commit
/// together with the sealed SSH credential and the deletion of the Vault value
/// row: a failed append leaves neither a Computer nor a deleted one-off entry
/// behind, and a success leaves no ephemeral credential or sealed row for the
/// Run to clean up.
pub(crate) async fn computer_ssh_create_after_probe(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshCreate,
    drop_credential: Option<Id>,
) -> Result<Outcome, ApiError> {
    computer_ssh_create_inner(
        context,
        account,
        command_id,
        fingerprint,
        arguments,
        drop_credential,
        false,
    )
    .await
}

/// Creates an SSH Computer, optionally removing the one-off Vault entry it
/// imported from in the same transaction.
async fn computer_ssh_create_inner(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshCreate,
    drop_credential: Option<Id>,
    verify_network: bool,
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
    let ComputerSshCreate {
        name,
        host,
        port,
        username,
        auth,
        host_key_fingerprint,
        workspace,
        sharing,
        read_only,
    } = arguments;
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Computer needs a name"));
    }
    if name.chars().count() > 64 {
        return Err(ApiError::invalid_argument(
            "a Computer name is at most 64 characters",
        ));
    }
    let host = host.trim().to_owned();
    let username = username.trim().to_owned();
    let workspace = normalize_ssh_workspace(&workspace.unwrap_or_default())?;
    neha_ssh::validate_settings(&host, port, &username, &host_key_fingerprint)
        .map_err(ApiError::invalid_argument)?;
    let owned = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computers
            .values()
            .filter(|computer| computer.owner == account.id && computer.kind == "ssh")
            .count()
    };
    if owned >= MAX_SSH_COMPUTERS_PER_USER {
        return Err(ApiError::quota(format!(
            "this User may have {MAX_SSH_COMPUTERS_PER_USER} SSH Computers"
        )));
    }
    // A Deployment that delegates tenant egress to a proxy can never dial an
    // SSH host, and one whose policy names no reachable address for it would
    // record a Computer every action refuses. Both are answered before the
    // record names one.
    if let Some(refusal) = context.ssh.dial_refusal() {
        return Err(ApiError::invalid_argument(refusal));
    }
    if verify_network {
        let security = &context.config.policy.security;
        crate::net::resolve_outbound_tcp(
            &host,
            port,
            security.allow_private_endpoints,
            &security.outbound_allowlist,
        )
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
        // The record may only name a host that presents the confirmed key, so
        // the handshake is checked before anything is written. It sends no
        // credential. The management path already did this probe outside its
        // global locks and passes `verify_network = false`.
        confirm_host_key(context, &host, port, &username, &host_key_fingerprint).await?;
    }
    let secret = neha_ssh::secret_from_input(&auth).map_err(ApiError::invalid_argument)?;
    let config = SshComputerConfig {
        host,
        port,
        username,
        host_key_fingerprint,
        auth_kind: ssh_auth_kind(&secret),
        read_only,
    };
    let computer = Id::new();
    let view = neha_record::entities::recorded_computer(
        computer,
        account.id,
        "ssh".to_owned(),
        workspace,
        name,
        sharing,
        false,
        Some(config),
        None,
        None,
    )
    .map_err(ApiError::invalid_argument)?;
    let result = json!(viewed_computer(
        &view,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let draft = EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(account.id),
        json!({
            "computer": view.id,
            "owner": view.owner,
            "kind": "ssh",
            "workspace": view.workspace,
            "name": view.name,
            "sharing": view.sharing,
            "space": false,
            "ssh": view.ssh,
        }),
    );
    // The credential is sealed into the same transaction as the event: a
    // failed append leaves neither behind.
    let secret_write = context
        .secrets
        .seal_ssh_credential_write(computer, &secret)
        .map_err(|_| ApiError::internal("cannot seal the SSH credential"))?;
    let mut drafts = vec![draft];
    let mut vault_writes = Vec::new();
    if let Some(entry) = drop_credential {
        drafts.push(
            EventDraft::new(
                EventKind::VaultRemoved,
                Author::User(account.id),
                json!({"entry": entry}),
            )
            .acting(account.id),
        );
        vault_writes.push(neha_record_sql::store::VaultValueWrite::Delete { entry });
    }
    let request =
        neha_record_sql::store::AppendRequest::new(command_id, fingerprint.clone(), drafts)
            .with_result(result.clone())
            .with_secret_writes(vec![secret_write])
            .with_vault_writes(vault_writes);
    let appended = crate::commands::append_request(context.store, request).await?;
    if appended.existing {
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

/// Changes one SSH Computer's connection settings.
pub(crate) async fn computer_ssh_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let current = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&arguments.computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "ssh" {
            return Err(ApiError::invalid_argument(
                "only an SSH Computer changes its SSH settings",
            ));
        }
        view
    };
    let recorded = current
        .ssh
        .clone()
        .ok_or_else(|| ApiError::internal("an SSH Computer records its connection settings"))?;
    // The default directory is checked before the new endpoint is confirmed,
    // so a bad path never makes the Space dial a host.
    let workspace = match arguments.workspace {
        Some(workspace) => normalize_ssh_workspace(&workspace)?,
        None => current.workspace.clone(),
    };
    let name = match arguments.name {
        Some(name) => {
            let name = name.trim().to_owned();
            if name.is_empty() {
                return Err(ApiError::invalid_argument("a Computer needs a name"));
            }
            if name.chars().count() > 64 {
                return Err(ApiError::invalid_argument(
                    "a Computer name is at most 64 characters",
                ));
            }
            name
        }
        None => current.name.clone(),
    };
    let host = arguments
        .host
        .map_or_else(|| recorded.host.clone(), |host| host.trim().to_owned());
    let port = arguments.port.unwrap_or(recorded.port);
    let username = arguments.username.map_or_else(
        || recorded.username.clone(),
        |username| username.trim().to_owned(),
    );
    let pinned = arguments.host_key_fingerprint.is_some();
    let host_key_fingerprint = arguments
        .host_key_fingerprint
        .unwrap_or_else(|| recorded.host_key_fingerprint.clone());
    let host_changed = host != recorded.host || port != recorded.port;
    if host_changed && !pinned {
        return Err(ApiError::invalid_argument(
            "the host or port changed; confirm the new host key fingerprint",
        ));
    }
    neha_ssh::validate_settings(&host, port, &username, &host_key_fingerprint)
        .map_err(ApiError::invalid_argument)?;
    if host != recorded.host {
        if let Some(refusal) = context.ssh.dial_refusal() {
            return Err(ApiError::invalid_argument(refusal));
        }
        let security = &context.config.policy.security;
        crate::net::resolve_outbound_tcp(
            &host,
            port,
            security.allow_private_endpoints,
            &security.outbound_allowlist,
        )
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    }
    // A new endpoint or a new pin is confirmed the same way a new Computer is:
    // the handshake must present the confirmed key before the change is
    // recorded, and this check sends no credential.
    if host_changed || host_key_fingerprint != recorded.host_key_fingerprint {
        confirm_host_key(context, &host, port, &username, &host_key_fingerprint).await?;
    }
    let secret = arguments
        .auth
        .as_ref()
        .map(neha_ssh::secret_from_input)
        .transpose()
        .map_err(ApiError::invalid_argument)?;
    let config = SshComputerConfig {
        host,
        port,
        username,
        host_key_fingerprint,
        auth_kind: secret.as_ref().map_or(recorded.auth_kind, ssh_auth_kind),
        read_only: arguments.read_only.unwrap_or(recorded.read_only),
    };
    let sharing = arguments.sharing.unwrap_or(current.sharing);
    let settings_changed = config != recorded;
    let workspace_changed = workspace != current.workspace;
    let sharing_changed = sharing != current.sharing;
    let renamed = name != current.name;
    if !settings_changed && !workspace_changed && !sharing_changed && !renamed && secret.is_none() {
        return Err(ApiError::invalid_argument(
            "the SSH Computer already has those settings",
        ));
    }
    if sharing_changed && sharing == ComputerSharing::Exclusive {
        let users = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            computer_users(&state, current.id).len()
        };
        if users > 1 {
            return Err(ApiError::invalid_argument(
                "a shared Computer with more than one Bot cannot become exclusive",
            ));
        }
    }
    let mut drafts = Vec::new();
    if renamed {
        drafts.push(EventDraft::new(
            EventKind::ComputerRenamed,
            Author::User(account.id),
            json!({"computer": current.id, "name": name}),
        ));
    }
    if settings_changed || workspace_changed || sharing_changed || secret.is_some() {
        let mut data = json!({"computer": current.id, "sharing": sharing});
        if settings_changed {
            data["ssh"] = json!(config);
        }
        if workspace_changed {
            data["workspace"] = json!(workspace);
        }
        drafts.push(EventDraft::new(
            EventKind::ComputerUpdated,
            Author::User(account.id),
            data,
        ));
    }
    // The change barrier is held from before the eviction until the append has
    // landed (successfully or not): a probe or runtime snapshot taken meanwhile
    // waits, so it never pairs the evicted settings with the next generation,
    // nor the old settings with the credential this command is about to store.
    let _changing = context.ssh.changing(current.id).await;
    // Forget the cached connection before the update is appended, so the pool
    // never hands an action a connection made with the settings this command
    // is about to replace; a failed append costs only a redial. The recorded
    // answer then reports the state the next action will find.
    context.ssh.evict(current.id);
    let mut answered = current.clone();
    answered.name = name;
    answered.sharing = sharing;
    answered.workspace = workspace;
    answered.ssh = Some(config);
    let result = json!(viewed_computer(
        &answered,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let mut secret_writes = Vec::new();
    if let Some(secret) = &secret {
        secret_writes.push(
            context
                .secrets
                .seal_ssh_credential_write(current.id, secret)
                .map_err(|_| ApiError::internal("cannot seal the SSH credential"))?,
        );
    }
    // A test pauses here, with the connection evicted and the barrier held, to
    // interleave a snapshot read with the `[evict, append]` window.
    #[cfg(test)]
    pause_ssh_update_before_append(command_id).await;
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    context.links.notify_change(current.id);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Closes a Computer's channel unless the size change it carried was recorded.
///
/// A size change that ends without a committed `ComputerUpdated` may have
/// resized the Computer while the record and generations still name the old
/// tier, or may have left a resized desktop behind. Closing the channel makes
/// the Computer reconnect, and the handshake restates the recorded size before
/// the new link can carry an action. The guard is disarmed only after the
/// event is committed and the new generations are queued.
struct GeometryLinkGuard<'a> {
    links: &'a crate::computer_link::ComputerLinks,
    link: Arc<ComputerLink>,
    armed: bool,
}

impl GeometryLinkGuard<'_> {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for GeometryLinkGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.links.disconnect(&self.link);
        }
    }
}

/// Validates one Computer update against the projection and returns its current
/// view and the screen-size change it requests, if any.
///
/// A Local Computer's update changes only its working directory; an SSH
/// Computer changes only its default remote directory here (its connection
/// settings have their own command); a Hosted Computer changes sharing and
/// screen size. The caller runs this read-only pass before taking any lock, so
/// an unknown, foreign, unsupported, or no-change update cannot create or
/// contend a per-Computer screen-geometry gate. It runs the same pass again
/// under the locks, where concurrent changes are handled.
fn validate_computer_update(
    context: &CommandContext<'_>,
    account: &Account,
    state: &State,
    arguments: &ComputerUpdate,
) -> Result<(ComputerView, Option<ScreenGeometry>), ApiError> {
    let view = state
        .computers
        .get(&arguments.computer)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Computer"))?;
    if view.owner != account.id {
        return Err(ApiError::not_found("no such Computer"));
    }
    let sharing = arguments.sharing.unwrap_or(view.sharing);
    match view.kind.as_str() {
        "local" => {
            if arguments.screen_geometry.is_some() {
                return Err(ApiError::invalid_argument(
                    "only a Hosted Computer has a screen resolution",
                ));
            }
            if sharing != ComputerSharing::Shared {
                return Err(ApiError::invalid_argument(
                    "a Local Computer's sharing cannot change; its owner changes only its working directory",
                ));
            }
            if arguments.workspace.is_none() {
                return Err(ApiError::invalid_argument(
                    "a Local Computer update needs a working directory change",
                ));
            }
            return Ok((view, None));
        }
        "ssh" => {
            if arguments.workspace.is_none()
                || arguments.sharing.is_some()
                || arguments.screen_geometry.is_some()
            {
                return Err(ApiError::invalid_argument(
                    "only a Hosted Computer changes its sharing or screen size; an SSH Computer changes its working directory here and its connection settings through its own command",
                ));
            }
            return Ok((view, None));
        }
        "hosted" => {}
        _ => {
            return Err(ApiError::invalid_argument(
                "only a Hosted Computer changes its sharing or screen size, and only a Local or SSH Computer changes its working directory",
            ));
        }
    }
    if arguments.workspace.is_some() {
        return Err(ApiError::invalid_argument(
            "only a Local or SSH Computer changes its working directory",
        ));
    }
    if arguments.screen_geometry.is_some() && !context.links.offers_screen(view.id, &view.kind) {
        return Err(ApiError::invalid_argument(
            "this Computer has no screen to resize",
        ));
    }
    if view.space && sharing == ComputerSharing::Exclusive {
        return Err(ApiError::invalid_argument(
            "the Space Computer is shared and stays shared",
        ));
    }
    let geometry_changed = arguments
        .screen_geometry
        .is_some_and(|geometry| geometry != view.screen_geometry.unwrap_or_default());
    if view.sharing == sharing && !geometry_changed {
        return Err(ApiError::invalid_argument(
            if arguments.screen_geometry.is_some() {
                "the Computer already has that screen resolution"
            } else {
                "the Computer already has that sharing"
            },
        ));
    }
    if sharing == ComputerSharing::Exclusive && computer_users(state, view.id).len() > 1 {
        return Err(ApiError::invalid_argument(
            "a shared Computer with more than one Bot cannot become exclusive",
        ));
    }
    let geometry_change = if geometry_changed {
        arguments.screen_geometry
    } else {
        None
    };
    Ok((view, geometry_change))
}

/// Changes who may use one of the caller's Hosted Computers or the size of its
/// Bot desktops, a Local Computer's working directory, or an SSH Computer's
/// default remote directory.
pub(crate) async fn computer_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Read-only precheck before any lock. An unknown, foreign, unsupported, or
    // no-change update is refused here, so it never creates a per-Computer
    // gate entry or contends a real Computer's gate, and sharing-only or
    // equal-tier updates never take the geometry gate.
    let precheck = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)
    };
    let (precheck_view, geometry_change) = match precheck {
        Ok(found) => found,
        Err(error) => {
            // A duplicate of a command that committed while that read ran is
            // answered with its recorded outcome instead of the stale refusal.
            if let Some(outcome) =
                replay_owned_computer(context.store, command_id, &fingerprint, account).await?
            {
                return Ok(outcome);
            }
            return Err(error);
        }
    };
    // A Local Computer's working-directory change goes through its daemon on
    // the machine; an SSH Computer's default remote directory is recorded
    // directly, like its own settings command.
    if precheck_view.kind == "local" {
        return local_workspace_update(
            context,
            account,
            command_id,
            fingerprint,
            arguments,
            precheck_view,
        )
        .await;
    }
    if precheck_view.kind == "ssh" {
        return ssh_workspace_update(context, account, command_id, fingerprint, arguments).await;
    }
    #[cfg(test)]
    pause_geometry_precheck(command_id).await;
    // Only a real geometry change on an authorized Hosted Computer with a
    // screen takes the per-Computer gate. A screen action takes the same gate,
    // so an in-flight action finishes before the resize starts and a waiting
    // action observes the new generation after this update commits. The gate
    // ranks below the Computer-assignment lock, which is taken only after the
    // resize's network acknowledgement: the ten-second RPC must not block every
    // Computer assignment in the Space.
    let _geometry = if geometry_change.is_some() {
        Some(context.locks.screen_geometry(arguments.computer).await)
    } else {
        None
    };
    let mut geometry_guard = None;
    let mut resized_geometry = None;
    if _geometry.is_some() {
        // Validate under the per-Computer gate before the RPC. The assignment
        // lock is deliberately not held yet.
        if let Some(outcome) =
            replay_owned_computer(context.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        let (current, pending_geometry) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            validate_computer_update(context, account, &state, &arguments)?
        };
        // The change is recorded only after the Computer acknowledges that it
        // applied the size: an offline Computer, an older channel that cannot
        // decode the request, a refused resize, or a lost answer all leave the
        // record and every screen's generation as they were.
        if let Some(geometry) = pending_geometry {
            let link = context.links.link(current.id).ok_or_else(|| {
                ApiError::invalid_argument(
                    "this Computer is offline; wake the Computer, then try again to change its screen size",
                )
            })?;
            if link.channel_version() < neha_computer::channel::SCREEN_GEOMETRY_VERSION {
                return Err(ApiError::invalid_argument(
                    "this Computer speaks an older channel version and cannot change its screen resolution; update the Computer, then try again",
                ));
            }
            let link_guard = GeometryLinkGuard {
                links: context.links,
                link: Arc::clone(&link),
                armed: true,
            };
            let request = context.links.next_id();
            let answer = match tokio::time::timeout(
                SCREEN_GEOMETRY_TIMEOUT,
                link.set_screen_geometry(request, geometry),
            )
            .await
            {
                Ok(answer) => answer,
                Err(_) => {
                    return Err(ApiError::unavailable(
                        "the Computer did not answer the screen size change in time; wake the Computer, then try again",
                    ));
                }
            };
            match answer {
                Answer::ScreenGeometryApplied { error: None } => {}
                Answer::ScreenGeometryApplied {
                    error: Some(reason),
                } => {
                    return Err(ApiError::conflict(format!(
                        "the Computer could not change its screen size: {reason}"
                    )));
                }
                Answer::Gone(_) => {
                    return Err(ApiError::invalid_argument(
                        "the Computer went offline before it changed its screen size; wake the Computer, then try again",
                    ));
                }
                Answer::Failed(reason) => {
                    return Err(ApiError::conflict(format!(
                        "the Computer refused the screen size change: {reason}"
                    )));
                }
                _ => {
                    return Err(ApiError::internal(
                        "the Computer answered the screen size change with an unexpected frame",
                    ));
                }
            }
            resized_geometry = Some(geometry);
            geometry_guard = Some(link_guard);
        }
    }
    // The network RPC is done. Briefly take the global assignment lock to
    // validate ownership and any conflict against the current projection, then
    // append the event; the lock never covers the RPC.
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (current, geometry_change) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    let sharing = arguments.sharing.unwrap_or(current.sharing);
    // A concurrent change between the precheck and the locks can turn an
    // equal-tier request into a real change after this call skipped the gate.
    // Refuse it so the retry takes the gate rather than changing geometry
    // ungated.
    if geometry_change.is_some() && _geometry.is_none() {
        return Err(ApiError::conflict(
            "the Computer's screen size changed while this update was waiting; try again",
        ));
    }
    // The acknowledgement names the geometry this update asked for. If the
    // final validation sees a different pending change, refuse rather than
    // record a size the Computer did not acknowledge.
    if let Some(resized) = resized_geometry
        && geometry_change != Some(resized)
    {
        return Err(ApiError::conflict(
            "the Computer's screen size changed while this update was waiting; try again",
        ));
    }
    let mut updated = current.clone();
    updated.sharing = sharing;
    if geometry_change.is_some() {
        updated.screen_geometry = arguments.screen_geometry;
    }
    let result = json!(viewed_computer(
        &updated,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let mut data = json!({"computer": arguments.computer, "sharing": sharing});
    if let Some(geometry) = geometry_change {
        data["screen_geometry"] = json!(geometry);
    }
    // A size update carries the newer payload; a sharing-only update keeps the
    // event at version 1 so an older reader still replays it.
    let draft = EventDraft::new(EventKind::ComputerUpdated, Author::User(account.id), data);
    let draft = if geometry_change.is_some() {
        draft.at_version(2)
    } else {
        draft
    };
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        if let Some(guard) = geometry_guard.take() {
            guard.disarm();
        }
        return recorded_outcome(context.store, command_id).await;
    }
    if geometry_change.is_some() {
        crate::screens::control::notify_screen_generation(
            context.screens,
            context.links,
            context.state,
            current.id,
        )
        .await;
    }
    if let Some(guard) = geometry_guard.take() {
        guard.disarm();
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes a Local Computer's working directory through its daemon.
///
/// The owner's chosen path is checked against the Local Computer's path style
/// first, then the daemon on the machine validates, creates, and persists the
/// directory and answers with its canonical path. The Space records the change
/// only after that answer, so a refusal or a lost answer leaves the record
/// untouched. The Computer-assignment lock is held across the bounded
/// ten-second request, so two concurrent updates cannot record different
/// directories.
#[allow(clippy::too_many_arguments)]
async fn local_workspace_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerUpdate,
    current: ComputerView,
) -> Result<Outcome, ApiError> {
    let path = arguments
        .workspace
        .as_deref()
        .ok_or_else(|| ApiError::internal("a Local Computer update names a working directory"))?;
    let style = neha_bot::computer_access::computer_path_style(
        &current,
        None,
        context.links.declared_path_style(current.id),
    );
    let normalized = neha::folder::normalize_workspace_for(path, style).map_err(|error| {
        ApiError::invalid_argument(format!("a working directory {}", error.reason()))
    })?;
    // One Local Computer changes its working directory at a time. The gate is
    // per Computer, so the slow daemon round trip never blocks another
    // Computer's changes or assignments; the global assignment lock is taken
    // only after the acknowledgement for the final check and append.
    let _change = context.locks.workspace_change(current.id).await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Re-validate under the per-Computer gate: ownership, kind, and any
    // concurrent workspace change.
    let (current, _) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    let old_workspace = current.workspace.clone();
    let link = context.links.link(current.id).ok_or_else(|| {
        ApiError::invalid_argument(
            "This computer is offline. Connect it before changing its working directory.",
        )
    })?;
    if link.channel_version() < neha_computer::channel::WORKSPACE_MANAGEMENT_VERSION {
        return Err(ApiError::invalid_argument(
            "This computer speaks an older channel version and cannot change its working directory; update the Computer, then try again",
        ));
    }
    let request = context.links.next_id();
    let answer = match tokio::time::timeout(
        WORKSPACE_CHANGE_TIMEOUT,
        link.set_workspace(request, normalized),
    )
    .await
    {
        Ok(answer) => answer,
        Err(_) => {
            return Err(ApiError::unavailable(
                "the Computer did not answer the working directory change in time; check that it is still connected, then try again",
            ));
        }
    };
    let canonical = match answer {
        Answer::WorkspaceUpdated { workspace, error } => match (workspace, error) {
            (Some(canonical), None) => canonical,
            (_, Some(reason)) => return Err(ApiError::invalid_argument(reason)),
            _ => {
                return Err(ApiError::internal(
                    "the Computer answered the working directory change with neither a directory nor a reason",
                ));
            }
        },
        Answer::Gone(_) => {
            return Err(ApiError::invalid_argument(
                "This computer went offline before it changed its working directory. Connect it, then try again.",
            ));
        }
        Answer::Failed(reason) => {
            return Err(ApiError::internal(format!(
                "the Computer refused the working directory change: {reason}"
            )));
        }
        _ => {
            return Err(ApiError::internal(
                "the Computer answered the working directory change with an unexpected frame",
            ));
        }
    };
    if canonical.trim().is_empty() {
        return Err(ApiError::internal(
            "the Computer named an empty working directory",
        ));
    }
    let mut canonical = canonical;
    if style == neha::folder::PathStyle::Windows
        && let Some(stripped) = canonical.strip_prefix(r"\\?\")
    {
        canonical = stripped.to_owned();
    }
    // The daemon acknowledged a path; only a canonical recorded workspace may
    // reach the record. Refuse an unusable answer and put the daemon back on
    // the recorded directory (or drop its channel) rather than publish it.
    let canonical = match neha::folder::normalize_recorded_workspace_for(&canonical, style) {
        Ok(canonical) => canonical,
        Err(error) => {
            rollback_workspace_change(context, &link, &old_workspace).await;
            return Err(ApiError::invalid_argument(format!(
                "the Computer named an unusable working directory: {}",
                error.reason()
            )));
        }
    };

    // Record the change under the short global lock. The daemon already
    // serves `canonical`; if the record cannot follow, put the daemon back on
    // the recorded directory (or close its channel) before answering an error,
    // and publish the new reported directory only after the record commits.
    let _assignment = context.locks.computer_assignments().await;
    let replayed =
        match replay_owned_computer(context.store, command_id, &fingerprint, account).await {
            Ok(outcome) => outcome,
            Err(error) => {
                drop(_assignment);
                rollback_workspace_change(context, &link, &old_workspace).await;
                return Err(error);
            }
        };
    if let Some(outcome) = replayed {
        drop(_assignment);
        rollback_workspace_change(context, &link, &old_workspace).await;
        return Ok(outcome);
    }
    let validated = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)
    };
    let (current, _) = match validated {
        Ok(found) => found,
        Err(error) => {
            drop(_assignment);
            rollback_workspace_change(context, &link, &old_workspace).await;
            return Err(error);
        }
    };
    let mut updated = current.clone();
    updated.workspace = canonical.clone();
    let mut result = json!(viewed_computer(
        &updated,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    // `viewed_computer` overlays a Local Computer's last reported directory,
    // which is still the old one until the record commits; this outcome names
    // the canonical directory the daemon acknowledged.
    result["workspace"] = json!(canonical);
    let data = json!({
        "computer": current.id,
        "sharing": current.sharing,
        "workspace": canonical,
    });
    let draft =
        EventDraft::new(EventKind::ComputerUpdated, Author::User(account.id), data).at_version(2);
    let appended = match append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            drop(_assignment);
            rollback_workspace_change(context, &link, &old_workspace).await;
            return Err(error);
        }
    };
    if appended.existing {
        drop(_assignment);
        rollback_workspace_change(context, &link, &old_workspace).await;
        return recorded_outcome(context.store, command_id).await;
    }
    link.set_reported_workspace(Some(canonical));
    drop(_assignment);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Tries to put the daemon back on the directory the record kept after the
/// Space failed to record a change the daemon already applied.
///
/// A record with no directory has no old path to restore, and a daemon that
/// refuses the restore may still serve the refused change: closing its channel
/// makes the next greeting and bind use the record again.
async fn rollback_workspace_change(
    context: &CommandContext<'_>,
    link: &Arc<crate::computer_link::ComputerLink>,
    old_workspace: &str,
) {
    if old_workspace.trim().is_empty() {
        context.links.disconnect(link);
        return;
    }
    let request = context.links.next_id();
    let restored = matches!(
        tokio::time::timeout(
            WORKSPACE_CHANGE_TIMEOUT,
            link.set_workspace(request, old_workspace.to_owned()),
        )
        .await,
        Ok(Answer::WorkspaceUpdated {
            workspace: Some(ref workspace),
            error: None,
        }) if workspace == old_workspace
    );
    if !restored {
        context.links.disconnect(link);
    }
}

/// Changes an SSH Computer's default remote directory.
///
/// An SSH Computer is dialed by the Space itself, so no daemon round trip is
/// needed; the path follows the same rules as `computer ssh update`, and the
/// cached connection is evicted so the next action dials with the new base
/// directory.
#[allow(clippy::too_many_arguments)]
async fn ssh_workspace_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerUpdate,
) -> Result<Outcome, ApiError> {
    let raw = arguments
        .workspace
        .as_deref()
        .ok_or_else(|| ApiError::internal("an SSH Computer update names a working directory"))?;
    let workspace = normalize_ssh_workspace(raw)?;
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (current, _) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    if workspace == current.workspace {
        return Err(ApiError::invalid_argument(
            "the Computer already has that working directory",
        ));
    }
    let mut updated = current.clone();
    updated.workspace = workspace.clone();
    let result = json!(viewed_computer(
        &updated,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let data = json!({
        "computer": current.id,
        "sharing": current.sharing,
        "workspace": workspace,
    });
    // The change barrier is held from before the eviction until the append has
    // landed, so a runtime snapshot never pairs the old connection with the
    // new directory.
    let _changing = context.ssh.changing(current.id).await;
    context.ssh.evict(current.id);
    let draft = EventDraft::new(EventKind::ComputerUpdated, Author::User(account.id), data);
    let appended = append(
        context.store,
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
    context.links.notify_change(current.id);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Renames one of the caller's Computers.
pub(crate) async fn computer_rename(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    name: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Computer needs a name"));
    }
    if name.chars().count() > 64 {
        return Err(ApiError::invalid_argument(
            "a Computer name is at most 64 characters",
        ));
    }
    let current = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if !matches!(view.kind.as_str(), "hosted" | "local") {
            return Err(ApiError::invalid_argument(
                "only a Hosted or Local Computer can be renamed",
            ));
        }
        if view.space && view.kind == "hosted" {
            return Err(ApiError::invalid_argument(
                "the Space Computer cannot be renamed",
            ));
        }
        view
    };
    let mut updated = current.clone();
    updated.name = name.clone();
    let result = json!(viewed_computer(
        &updated,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let draft = EventDraft::new(
        EventKind::ComputerRenamed,
        Author::User(account.id),
        json!({"computer": computer, "name": name}),
    );
    let appended = append(
        context.store,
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

/// Chooses how much a Local Computer's owner lets their Bots do there.
///
/// The machine runs actions natively as its own user, so the policy is the
/// owner's standing consent for it. Only the owner records one, and only for a
/// Local Computer: a Hosted Computer is fenced by its container, and an SSH
/// Computer has no Neha runtime whose conduct a policy could describe.
pub(crate) async fn computer_execution_policy_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    policy: neha::record::LocalExecutionPolicy,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    if policy == neha::record::LocalExecutionPolicy::Disabled {
        return Err(ApiError::invalid_argument(
            "the Paused execution policy was removed; use allow, ask_first, or ask_every",
        ));
    }
    let current = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "local" {
            return Err(ApiError::invalid_argument(
                "only a Local Computer has an execution policy",
            ));
        }
        view
    };
    let mut updated = current;
    updated.execution_policy = Some(policy);
    let result = json!(viewed_computer(
        &updated,
        context.runtime,
        context.links,
        context.ssh,
        context.worker,
        context.compute_meter(),
    ));
    let draft = EventDraft::new(
        EventKind::LocalExecutionPolicySet,
        Author::User(account.id),
        json!({"computer": computer, "policy": policy}),
    );
    let appended = append(
        context.store,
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

/// Asks one Local Computer's daemon to show the native permission guide or
/// open the operating system's permission settings for one denied permission.
///
/// The command is owner-only and takes effect on the connected daemon only;
/// it appends no record event. An offline Computer, an older daemon that
/// cannot decode the frame, or a driver without a permission guide answers a
/// clear refusal instead of silently doing nothing.
pub(crate) async fn computer_permission_request(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
    permission: String,
    open_settings: bool,
) -> Result<Outcome, ApiError> {
    if !matches!(permission.as_str(), "accessibility" | "screen_recording") {
        return Err(ApiError::invalid_argument(
            "a permission guide covers accessibility or screen_recording",
        ));
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "local" {
            return Err(ApiError::invalid_argument(
                "only a Local Computer has a native permission guide",
            ));
        }
    }
    let link = context.links.link(computer).ok_or_else(|| {
        ApiError::unavailable(
            "this Local Computer is offline; open it on the machine, keep it connected, then try again",
        )
    })?;
    if link.channel_version() < neha_computer::channel::PERMISSION_REQUEST_VERSION {
        return Err(ApiError::invalid_argument(format!(
            "this Local Computer speaks channel version {}; update it to channel version {} and reconnect it to use the permission guide",
            link.channel_version(),
            neha_computer::channel::PERMISSION_REQUEST_VERSION
        )));
    }
    let id = context.links.next_id();
    let answer = match tokio::time::timeout(
        std::time::Duration::from_secs(35),
        link.request(
            id,
            neha_computer::HostFrame::PermissionRequest {
                id,
                permission,
                open_settings,
            },
        ),
    )
    .await
    {
        Ok(answer) => answer,
        Err(_) => {
            return Err(ApiError::unavailable(
                "the Local Computer did not answer the permission request in time; check that it is still connected, then try again",
            ));
        }
    };
    let message = match answer {
        Answer::ActionResult { result, .. }
            if result.status == neha::computer::ActionStatus::Succeeded =>
        {
            let message = result.output.text.trim().to_owned();
            if message.is_empty() {
                "the Local Computer opened its permission guidance".to_owned()
            } else {
                message
            }
        }
        Answer::ActionResult { result, .. } => {
            let reason = result
                .error
                .or_else(|| {
                    let text = result.output.text.trim().to_owned();
                    (!text.is_empty()).then_some(text)
                })
                .unwrap_or_else(|| "the Local Computer refused the permission request".to_owned());
            return Err(ApiError::invalid_argument(reason));
        }
        Answer::Failed(reason) => return Err(ApiError::invalid_argument(reason)),
        Answer::Gone(reason) => {
            return Err(ApiError::unavailable(format!(
                "the Local Computer went offline before answering the permission request: {reason}"
            )));
        }
        _ => {
            return Err(ApiError::internal(
                "the Local Computer answered the permission request unexpectedly",
            ));
        }
    };
    Ok(Outcome {
        committed: None,
        result: json!({ "message": message }),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Clears a Hosted Computer's Workspace.
///
/// The reset changes the Workspace through its owning runtime; it writes no
/// event. The command identifier is claimed in the record before the clear, so
/// two deliveries cannot both clear it. The id stays usable while the reset is
/// in doubt:
///
/// - A same-id delivery that arrives while this process runs the reset waits
///   for that delivery and repeats its answer, so a lost answer is recovered
///   without a new command id.
/// - A definite failure (the Supervisor answered a failure, the local clear
///   failed, or the delivery stopped before any unknown outcome) leaves the
///   claimed row NULL and releases the Computer, so a later same-id retry takes
///   the row over and runs the reset again.
/// - An unknown Supervisor outcome is different: the reset mark stays held
///   until the worker manager confirms it, and a same-id retry is a transient
///   Conflict for exactly as long as that doubt lasts. Only after the manager
///   clears the mark without settling the row may a retry take it over.
#[cfg(test)]
static FAIL_ARCHIVED_RESET_SETTLE: std::sync::Mutex<Option<Id>> = std::sync::Mutex::new(None);

/// Makes the next archived-reset settle transaction for this Computer fail
/// before touching the ledger, for the atomic-settle retry test.
#[cfg(test)]
pub(crate) fn fail_archived_reset_settle_for_test(computer: Id) {
    *FAIL_ARCHIVED_RESET_SETTLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(computer);
}

#[cfg(test)]
fn take_archived_reset_settle_failure(computer: Id) -> bool {
    let mut guard = FAIL_ARCHIVED_RESET_SETTLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *guard == Some(computer) {
        *guard = None;
        true
    } else {
        false
    }
}

pub(crate) async fn computer_reset(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
) -> Result<Outcome, ApiError> {
    // Answer a recorded reset before the busy check: a client that lost the
    // first answer must get it even when the Bot has since started new work.
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "hosted" {
            return Err(ApiError::invalid_argument(
                "only a Hosted Computer can be reset; a Local or SSH Computer belongs to its machine",
            ));
        }
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await?
        && record.result.is_some()
    {
        return reset_replayed(record, account, computer);
    }
    if let Some(row) = context
        .store
        .computer_workspace_archive(computer)
        .await
        .map_err(store_error)?
        && matches!(
            row.state,
            WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring
        )
    {
        return Err(ApiError::conflict(
            "this Computer's Workspace is being archived or restored; retry once it finishes",
        ));
    }
    // Only one delivery in this Space process may run one command id. A
    // duplicate waits instead of racing the owner, and takes the id over once a
    // definite failure released it. The guard is held until this delivery
    // answers (or, for a local clear, until its owned completion task finishes),
    // so the guard's own notification is the only wake a duplicate sees.
    // A single monotonic deadline bounds the entire wait loop across turnovers.
    let wait_deadline = tokio::time::Instant::now() + RESET_ANSWER_WAIT;
    let owned = loop {
        match ResetClaim::acquire(context.runtime, command_id) {
            ResetClaim::Owned(guard) => break guard,
            ResetClaim::Busy(notify) => {
                // Register for the wake before re-reading the claim map, so a
                // release between taking the notification and awaiting it is
                // never missed.
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !ResetClaim::is_current(context.runtime, command_id, &notify) {
                    if tokio::time::Instant::now() >= wait_deadline {
                        return Err(ApiError::conflict(
                            "the reset this command started is still running; retry the same command",
                        ));
                    }
                    continue;
                }
                if tokio::time::timeout_at(wait_deadline, notified)
                    .await
                    .is_err()
                {
                    // No answer yet: report a retryable Conflict rather than
                    // the permanent one the claimed row used to produce.
                    return Err(ApiError::conflict(
                        "the reset this command started is still running; retry the same command",
                    ));
                }
                if let Some(record) = existing(context.store, command_id, &fingerprint).await?
                    && record.result.is_some()
                {
                    return reset_replayed(record, account, computer);
                }
            }
        }
    };
    // The owner may have settled the row between the read above and this
    // delivery acquiring the id.
    if let Some(record) = existing(context.store, command_id, &fingerprint).await?
        && record.result.is_some()
    {
        return reset_replayed(record, account, computer);
    }
    let (workspace, bots, shared) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runtime = context
            .runtime
            .lock()
            .map_err(|_| ApiError::internal("runtime state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "hosted" {
            return Err(ApiError::invalid_argument(
                "only a Hosted Computer can be reset; a Local Computer belongs to its machine",
            ));
        }
        // The mark and the unknown-outcome marker are read under the same lock
        // that begins a reset, so a retry cannot decide the previous outcome is
        // known while the manager is still deciding.
        if runtime.is_unknown_reset(computer) {
            return Err(ApiError::conflict(
                "the previous reset's result is not confirmed yet; retry the same command once \
                 the Space confirms it",
            ));
        }
        if runtime.is_resetting(computer) {
            return Err(ApiError::conflict("this Computer is already being reset"));
        }
        // A started run stays on the Computer it started on, even after its
        // Bot moved. A queued run has no Computer yet, so its Bot's current
        // Computer decides. Both cases must block the reset.
        let busy = state.runs.values().any(|run| {
            run.status.is_active()
                && (run.computer == Some(computer)
                    || (run.computer.is_none()
                        && state
                            .bots
                            .get(&run.bot)
                            .is_some_and(|bot| bot.computer == computer))
                    || run
                        .actions
                        .iter()
                        .any(|action| action.computer == Some(computer)))
        });
        if busy {
            return Err(ApiError::conflict(
                "this Computer has a run in progress; wait for it to finish and reset again",
            ));
        }
        let bots: Vec<Id> = state
            .bots
            .values()
            .filter(|bot| bot.computer == computer)
            .map(|bot| bot.id)
            .collect();
        let shared = view.sharing == ComputerSharing::Shared;
        // From here the pump must not start a run on this Computer: the clear
        // would race the run's first write. The mark is dropped before return.
        // The runtime and the reset both derive the folder from the Computer,
        // not from a recorded path a stale or edited record could redirect at
        // the Space's own data.
        let workspace = if let Some(workspace) = runtime.hosted_workspace(computer) {
            workspace.clone()
        } else {
            derived_hosted_workspace(context, computer)?
        };
        runtime.begin_reset(computer);
        (workspace, bots, shared)
    };
    // The mark keeps Run pumps off this Computer until the clear finished or
    // failed. Every exit below, success or error, must clear it and wake the
    // pumps a Message queued during the reset, because no `Outcome` reaches
    // the caller on an error path.
    let mut reset = ResetRun::new(context, computer);
    // The record is the cross-process single flight: only the delivery that
    // claimed the id may run the clear. A row left NULL by a definite failure
    // (no reset mark and no unknown outcome in this process) is exactly the
    // retryable state, so a retry takes it over instead of claiming again.
    match existing(context.store, command_id, &fingerprint).await? {
        Some(record) if record.result.is_some() => {
            // Another delivery settled the id while this one began the reset
            // mark: answer its result without clearing anything.
            reset.settle();
            return reset_replayed(record, account, computer);
        }
        Some(_) => {
            // An unsettled row this process did not mark as a local definite
            // failure may belong to another Space replica that is still running
            // the same reset, e.g. after a reconnect sent the retry to a
            // different Pod. Give that delivery a short bounded moment to
            // record its answer before taking the row over. Cross-Pod safety
            // rests on single-owner Space lease fencing, graceful drain handoff,
            // and settling the command row before releasing the reset mark (the
            // Supervisor's reset generation serializes concurrent resets, not a
            // completed reset followed by a later clear). When this process
            // itself observed the definite failure, no remote owner can exist
            // and we skip the grace sleep immediately.
            let locally_failed = context
                .runtime
                .lock()
                .ok()
                .is_some_and(|mut runtime| runtime.take_reset_failed(command_id));
            if !locally_failed
                && let Some(outcome) = recorded_reset_within(
                    context,
                    command_id,
                    account,
                    computer,
                    RESET_TAKEOVER_GRACE,
                )
                .await?
            {
                reset.settle();
                return Ok(outcome);
            }
        }
        None => match context.store.claim_command(command_id, &fingerprint).await {
            Ok(None) => {}
            Ok(Some(record)) => {
                if record.result.is_some() {
                    reset.settle();
                    return reset_replayed(record, account, computer);
                }
                // Another process claimed the id between the read and the
                // claim: wait for its answer instead of clearing a second
                // time. The local mark stays until the answer, so a Run on
                // this process cannot write into a Workspace another delivery
                // may still be clearing.
                let waited = recorded_reset_within(
                    context,
                    command_id,
                    account,
                    computer,
                    RESET_ANSWER_WAIT,
                )
                .await;
                reset.settle();
                return match waited? {
                    Some(outcome) => Ok(outcome),
                    None => Err(ApiError::conflict(
                        "another delivery of this reset is still running; retry the same command",
                    )),
                };
            }
            Err(error) => {
                reset.settle();
                return Err(store_error(error));
            }
        },
    }

    reset.mark_claimed(command_id);
    // A reset clears the Workspace every background process on it still
    // writes to. End them before the clear, and delete their rows and sealed
    // launch rules so no hydration can resume a process whose files are gone.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }

    // The result this command records once the clear is confirmed. The Worker
    // path hands it to the manager's recovery before the clear runs, because a
    // lost answer must still settle the row when the Supervisor later confirms
    // the reset; otherwise the row would stay NULL and a same-id retry could
    // clear the Workspace again after Runs resumed.
    let result = json!({
        "computer": computer,
        "bots": bots,
        "kind": "hosted",
        "user": account.id,
    });
    if let Some(worker) = context.worker {
        // Leave `owned` in the outer scope so `reset` always drops before
        // `owned` releases `reset_claims`, even if cancelled while waiting on
        // `lock_lifecycle`.
        // A manager reconcile for this Computer may be in flight; a reset must
        // not interleave with its create/start/stop on the Supervisor.
        // Bind `_lifecycle` before moving `reset` into this scope so on any
        // drop/cancellation `ResetRun::drop` marks `unknown_resets` while
        // `_lifecycle` is still held, before `reconcile_reset` can run and call
        // `end_reset`.
        let _lifecycle = worker.lock_lifecycle(computer).await;
        let mut reset = reset;
        // `archived` means the Workspace is an S3 object and the Computer has
        // no PVC: a reset clears the object and the ledger directly, seconds
        // on the happy path. A transfer in flight conflicts so a reset can
        // never race the volume or the archive object.
        let mut stale_active_archive: Option<WorkspaceArchiveRow> = None;
        if let Some(row) = context
            .store
            .computer_workspace_archive(computer)
            .await
            .map_err(store_error)?
        {
            match row.state {
                WorkspaceArchiveState::Archived => {
                    // Order matters for crash consistency:
                    // 1. clear a residual PVC first and fail closed (503) when
                    //    the Supervisor cannot confirm it gone (404/422 mean
                    //    there is none); no ledger or S3 state changes yet;
                    // 2. delete the ledger row so no archived pointer can ever
                    //    outlive the object;
                    // 3. delete the S3 object best effort, queueing it for
                    //    retry/purge; a failure is an orphan, never a dead
                    //    Pointer.
                    let key = row.object_key.ok_or_else(|| {
                        ApiError::internal("the archived Workspace has no object record")
                    })?;
                    if let Err(error) = worker.delete_supervisor_worker(computer).await {
                        tracing::warn!(
                            target: "neha::worker",
                            event = "worker.reset.residual_cleanup_failed",
                            computer_id = %computer,
                            error_message = scrub_error(&error).as_str(),
                            "an archived reset could not clear the residual Worker volume"
                        );
                        return Err(ApiError::unavailable(format!(
                            "the archived Workspace's residual Worker volume could not be \
                             cleared: {error}"
                        )));
                    }
                    // A crash or store failure after the ledger delete but
                    // before settling the command would leave the same
                    // command's retry unable to see the archived row and its
                    // Supervisor DELETE already done. The Store transaction
                    // deletes the ledger row and settles the command atomically.
                    #[cfg(test)]
                    if take_archived_reset_settle_failure(computer) {
                        return Err(ApiError::internal("injected archived reset settle failure"));
                    }
                    let _ = context
                        .store
                        .settle_archived_reset(computer, command_id, result.clone())
                        .await
                        .map_err(store_error)?;
                    worker.forget_workspace_archive(computer);
                    // The ledger row is gone; the obsolete nonce object is
                    // queued for the manager's background delete retry and
                    // sweep so reset never waits on S3.
                    worker.queue_orphan_object(&key);
                    reset.settle();
                    context.links.notify_change(computer);
                    return Ok(Outcome {
                        committed: None,
                        result,
                        queued: Vec::new(),
                        events: Vec::new(),
                    });
                }
                WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring => {
                    return Err(ApiError::conflict(
                        "this Computer's Workspace is being archived or restored; retry once it \
                         finishes",
                    ));
                }
                WorkspaceArchiveState::Active => {
                    // Active rows never carry archive metadata through this
                    // Space's transitions; keep the reset from silently
                    // leaving an orphaned object if one ever appears.
                    if row.object_key.is_some() || row.sha256.is_some() || row.bytes.is_some() {
                        stale_active_archive = Some(row);
                    }
                }
            }
        }
        // Until the Supervisor registers its tracker, a cancelled caller owns
        // cleanup; afterwards recovery owns the mark.
        let registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        reset.track(Arc::clone(&registered));
        let lease = match worker
            .reset(
                computer,
                Arc::clone(&registered),
                command_id,
                result.clone(),
            )
            .await
        {
            Ok(lease) => lease,
            Err(error) => {
                if error.is_unknown() {
                    // The Supervisor may still be clearing the Workspace, so the
                    // mark stays until its result is known, and the manager wakes
                    // the pumps when it recovers the result.
                    reset.handoff();
                } else {
                    reset.settle_failed();
                }
                return Err(ApiError::unavailable(format!(
                    "cannot reset the Computer workspace: {}",
                    error.message()
                )));
            }
        };
        // Settle the command row BEFORE releasing the reset mark or forgetting
        // the tracking entry: if settlement fails or this task is cancelled
        // here, recovery keeps the confirmed tracking entry, retries
        // settlement, and releases the Computer only once the row is durable.
        if let Err(error) = settle_reset_command(context.store, command_id, result.clone()).await {
            lease.handoff();
            reset.handoff();
            return Err(store_error(error));
        }
        lease.complete();
        reset.settle();
        // A defensive cleanup for an impossible-but-dangerous active row that
        // still names an archive object: the reset already cleared the PVC,
        // so the recorded object is stale and must not be left addressable.
        if let Some(row) = stale_active_archive {
            // Clear the ledger pointer before the object: a crash in between
            // leaves an orphan object, never an archived row without bytes.
            let cleared = match context
                .store
                .delete_computer_workspace_archive(computer)
                .await
            {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::worker",
                        event = "worker.reset.stale_archive_forget_failed",
                        computer_id = %computer,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "a stale archive row could not be cleared after a reset"
                    );
                    false
                }
            };
            worker.forget_workspace_archive(computer);
            if cleared && let Some(key) = row.object_key.as_deref() {
                worker.queue_orphan_object(key);
            }
        }
        crate::space::workers::archive::record_workspace_awake(
            context.store,
            Some(worker),
            computer,
        )
        .await;
        Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        })
    } else {
        let root = context
            .local_hosted
            .ok_or_else(|| ApiError::internal("this Space has no local sandbox root"))?
            .root()
            .to_path_buf();
        let expected = Path::new("workspaces").join(computer.to_string());
        let requested = workspace.clone();
        // Hand the clear, command settlement, reset mark, and claim guard to an
        // owned task so cancelling the awaiting connection cannot leave a
        // cleared Workspace released to Runs while `commands.result` stays NULL.
        let clear = reset.into_local(command_id);
        let store = context.store.record();
        let settle_value = result.clone();
        let finished = tokio::spawn(async move {
            let _owned = owned;
            let clear = clear;
            let cleared = tokio::task::spawn_blocking(move || {
                let workspace = std::fs::canonicalize(&requested)?;
                if workspace != requested
                    || workspace == root
                    || !workspace.starts_with(&root)
                    || !workspace.ends_with(&expected)
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "the Workspace is not this Computer's folder under the Space home",
                    ));
                }
                #[cfg(test)]
                tests::maybe_pause_local_reset(computer);
                clear_workspace(&workspace)?;
                // A reset clears every entry, so the one directory a Shared
                // Hosted Computer promises is recreated empty before any run
                // lands here.
                if shared {
                    std::fs::create_dir_all(workspace.join("shared"))?;
                }
                Ok::<_, std::io::Error>(workspace)
            })
            .await;
            let failed = match cleared {
                Ok(Ok(_)) => None,
                Ok(Err(error)) => Some(error.to_string()),
                Err(error) => Some(error.to_string()),
            };
            if let Some(error) = failed {
                clear.complete_failed();
                return Err(LocalResetFailure::Clear(error));
            }
            // Settle the command row BEFORE releasing `resetting_computers` and
            // waking Runs: if settlement fails, keep the mark and record doubt
            // so a same-id retry cannot wipe new Run work.
            match settle_reset_command(&store, command_id, settle_value).await {
                Ok(()) => {
                    clear.complete();
                    Ok(())
                }
                Err(error) => {
                    clear.mark_unknown();
                    Err(LocalResetFailure::Settle(error))
                }
            }
        })
        .await;
        match finished {
            Ok(Ok(())) => Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            }),
            Ok(Err(LocalResetFailure::Clear(error))) => Err(ApiError::internal(format!(
                "cannot reset the Computer workspace: {error}"
            ))),
            Ok(Err(LocalResetFailure::Settle(error))) => Err(store_error(error)),
            Err(error) => Err(ApiError::internal(format!(
                "cannot reset the Computer workspace: {error}"
            ))),
        }
    }
}

/// Failure outcome of the owned local Hosted Computer reset task.
enum LocalResetFailure {
    Clear(String),
    Settle(neha_record_sql::store::StoreError),
}

/// Settles one `ComputerReset` command row, honoring test-only failure hooks.
async fn settle_reset_command(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    result: Value,
) -> Result<(), neha_record_sql::store::StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if crate::workers::take_fail_reset_settle_for_test(command_id) {
        return Err(neha_record_sql::store::StoreError::WriterGone);
    }
    store.settle_command(command_id, result).await
}

/// Revokes a Local Computer's credential and disconnects its daemon.
///
/// The Computer record stays: its Bots wait for it like any offline Computer.
/// Only the owner may revoke, and only a Local Computer; a Hosted worker's
/// credential is provisioned and withdrawn by the worker manager.
pub(crate) async fn computer_revoke(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let mut view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "local" {
            let message = if view.kind == "ssh" {
                "only a Local Computer can be revoked; delete an SSH Computer to remove its credential"
            } else {
                "only a Local Computer can be revoked; a Hosted Computer is withdrawn by its worker"
            };
            return Err(ApiError::invalid_argument(message));
        }
        view
    };
    // A Hello that passed authentication may still be about to publish its
    // link. The same gate orders that handshake's final check with this
    // revocation, so no channel survives behind the answer.
    let _revoking = context.links.lock_revocations().await;
    // Flush the stop scope before the channel is forgotten: a background
    // process outliving the credential revocation is exactly the orphan the
    // cascade exists to prevent.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    context
        .identity
        .revoke_computer(computer)
        .await
        .map_err(identity_error)?;
    if !context.links.forget(computer).await {
        return Err(ApiError::internal(
            "the Computer's channel did not stop; try revoking it again",
        ));
    }
    // The revoke withdrew every credential for this Computer while the
    // revocation gate was held, so this answer describes the unpaired state
    // the command just produced. The record stays: the Computer is offline,
    // not erased from history or the list.
    view.paired = Some(false);

    Ok(Outcome {
        committed: None,
        result: json!(viewed_computer(
            &view,
            context.runtime,
            context.links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        )),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Returns one of the caller's Hosted Computers, or the refusal every Desktop
/// action shares.
pub(crate) async fn computer_grant_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    bot: Id,
) -> Result<Outcome, ApiError> {
    computer_grant(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        bot,
        true,
    )
    .await
}

/// Revokes one of the caller's Bots' use of one of their Computers.
pub(crate) async fn computer_grant_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    bot: Id,
) -> Result<Outcome, ApiError> {
    computer_grant(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        bot,
        false,
    )
    .await
}

/// Adds or removes one Computer Grant, idempotently.
async fn computer_grant(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    bot: Id,
    granted: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A grant changes who may act on a Computer, which is the assignment the
    // Computer-assignment lock already orders against Bot creation and moves.
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (view, present) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        // A Grant can only be added on a Local or SSH Computer; a legacy or
        // corrupt Hosted Grant must still be removable.
        if granted && !matches!(view.kind.as_str(), "local" | "ssh") {
            return Err(ApiError::invalid_argument(
                "only a Local Computer or an SSH Computer can be granted to a Bot in this version",
            ));
        }
        let owned = state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        if owned.computer == view.id {
            return Err(ApiError::invalid_argument(
                "a Bot's Home Computer needs no grant",
            ));
        }
        let present = state.has_computer_grant(view.id, bot);
        // A grant makes the Bot a user of the Computer, so an exclusive
        // Computer stays limited to one Bot across Home and granted Bots.
        if granted
            && !present
            && view.sharing == ComputerSharing::Exclusive
            && (state.bots.values().any(|other| other.computer == view.id)
                || state
                    .granted_bots(view.id)
                    .iter()
                    .any(|known| *known != bot))
        {
            return Err(ApiError::invalid_argument(
                "an exclusive Computer cannot be used by more than one Bot; set it to shared first",
            ));
        }
        drop(state);
        (view, present)
    };
    let changed = granted != present;
    let result = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut view = viewed_computer(
            &view,
            context.runtime,
            context.links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        );
        fill_computer_roster(&state, &mut view, account.id);
        if granted && !view.granted_bots.contains(&bot) {
            view.granted_bots.push(bot);
            view.granted_bots.sort_by_key(|id| id.to_string());
        } else if !granted {
            view.granted_bots.retain(|known| *known != bot);
        }
        json!(crate::commands::responses::ComputerGrantResult {
            computer: view,
            bot,
            owner: account.id,
        })
    };
    if !changed {
        context
            .store
            .record_command_result(command_id, fingerprint.clone(), result.clone())
            .await
            .map_err(store_error)?;
        return replay_owned_computer(context.store, command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::not_found("no such Computer"));
    }
    let kind = if granted {
        EventKind::ComputerGrantAdded
    } else {
        EventKind::ComputerGrantRemoved
    };
    let draft = EventDraft::new(
        kind,
        Author::User(account.id),
        json!({"computer": computer, "bot": bot}),
    );
    let appended = append(
        context.store,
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
        committed: appended.events.first().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Returns one of the caller's Hosted Computers, or the refusal every Desktop
/// action shares.
fn owned_hosted_computer(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<ComputerView, ApiError> {
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let view = state
        .computers
        .get(&computer)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Computer"))?;
    if view.owner != account.id {
        return Err(ApiError::not_found("no such Computer"));
    }
    if view.kind != "hosted" {
        return Err(ApiError::invalid_argument(
            "only a Hosted Computer has a Desktop",
        ));
    }
    Ok(view)
}

/// Wakes a worker-backed Desktop.
pub(crate) async fn computer_wake(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let view = owned_hosted_computer(context, account, computer)?;
    let worker = context
        .worker
        .ok_or_else(|| ApiError::invalid_argument("this Space does not run managed Desktops"))?;
    // A Wake asks the manager to start a billed Worker. Hosted Compute is
    // checked before the hold is taken: a policy that refuses must leave no
    // demand behind for the next manager pass to honour.
    if let Some(meter) = context.compute_meter()
        && let Err(refusal) = meter.check_allowed(view.owner, account.id).await
    {
        return Err(ApiError::invalid_argument(refusal.message()));
    }
    // A User who wakes a Computer the Operator has funded again lifts the
    // drain immediately instead of waiting for the periodic re-check.
    worker.clear_draining(computer);
    worker.clear_workspace_archive_backoff(computer);
    worker.clear_workspace_restore_backoff(computer);
    worker
        .wake(computer)
        .await
        .map_err(|error| ApiError::unavailable(format!("the Desktop could not start: {error}")))?;
    crate::space::workers::archive::record_workspace_awake(context.store, Some(worker), computer)
        .await;
    // The drain may just have lifted: subscribed clients refresh now instead
    // of waiting for the manager's next recorded change.
    context.links.notify_change(computer);

    Ok(Outcome {
        committed: None,
        result: json!({"computer": viewed_computer(
            &view,
            context.runtime,
            context.links,
            context.ssh,
            context.worker,
            context.compute_meter()
        )}),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Stops a worker-backed Desktop that has no work or watcher.
pub(crate) async fn computer_stop(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    let view = owned_hosted_computer(context, account, computer)?;
    let worker = context
        .worker
        .ok_or_else(|| ApiError::invalid_argument("this Space does not run managed Desktops"))?;
    if worker.always_on() {
        return Err(ApiError::invalid_argument(
            "this Space keeps Desktops awake",
        ));
    }
    // A manager reconcile may be starting this Desktop right now. Wait for it
    // before deciding whether the Desktop is still idle: a Run or a viewer
    // that appears while this command waits must refuse the Stop.
    let _lifecycle = worker.lock_lifecycle(computer).await;
    if worker.has_run_demand(computer) {
        return Err(ApiError::invalid_argument(
            "a Desktop with work or a watcher cannot sleep",
        ));
    }
    let watched = context
        .screens
        .watched_bots()
        .iter()
        .any(|(known, _)| *known == computer)
        || context
            .screens
            .held()
            .iter()
            .any(|(known, _)| *known == computer);
    if watched {
        return Err(ApiError::invalid_argument(
            "a Desktop with work or a watcher cannot sleep",
        ));
    }
    // A sleeping Desktop takes its background processes with it. Ending them
    // through the cascade keeps the durable rows in step with what the
    // Computer will no longer hold once its channel closes.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    worker
        .stop(computer)
        .await
        .map_err(|error| ApiError::unavailable(format!("the Desktop could not stop: {error}")))?;
    crate::space::workers::archive::record_workspace_stop(context.store, Some(worker), computer)
        .await;
    context.links.notify_change(computer);

    Ok(Outcome {
        committed: None,
        result: json!({"computer": viewed_computer(
            &view,
            context.runtime,
            context.links,
            context.ssh,
            context.worker,
            context.compute_meter()
        )}),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Lists every Hosted Computer for a Space Owner or Admin.
///
/// The answer is read-only and carries no Workspace path, Chat, or file
/// content: it supports oversight, not operation of another User's Desktop.
pub(crate) fn computer_admin_inventory(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin lists managed Computers",
        ));
    }
    let Some(_worker) = context.worker else {
        return Ok(Outcome {
            committed: None,
            result: json!({"computers": []}),
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let owner_name = |owner: Id| {
        state
            .users
            .get(&owner)
            .map_or_else(String::new, |user| user.display_name.clone())
    };
    let mut computers: Vec<&ComputerView> = state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .collect();
    computers.sort_by(|left, right| {
        owner_name(left.owner)
            .cmp(&owner_name(right.owner))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
    });
    let rows = computers
        .into_iter()
        .map(|computer| {
            let viewed = viewed_computer(
                computer,
                context.runtime,
                context.links,
                context.ssh,
                context.worker,
                context.compute_meter(),
            );
            let mut bots: Vec<&BotView> = state
                .bots
                .values()
                .filter(|bot| bot.computer == computer.id)
                .collect();
            bots.sort_by(|left, right| {
                left.name
                    .cmp(&right.name)
                    .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
            });
            let mut row = json!({
                "id": computer.id,
                "owner": computer.owner,
                "owner_name": owner_name(computer.owner),
                "name": computer.name,
                "space": computer.space,
                "online": viewed.online,
                "screen": viewed.screen,
                "asleep": viewed.asleep,
                "starting": viewed.starting,
                "bots": bots
                    .into_iter()
                    .map(|bot| json!({"id": bot.id, "name": bot.name}))
                    .collect::<Vec<Value>>(),
            });
            if let Some(start_failed) = viewed.start_failed {
                row["start_failed"] = json!(start_failed);
            }
            if let Some(restoring) = viewed.restoring {
                row["restoring"] = json!(restoring);
            }
            row
        })
        .collect::<Vec<Value>>();

    Ok(Outcome {
        committed: None,
        result: json!({"computers": rows}),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Whether a forced stop of one Computer ends this Run.
///
/// A Run that works the Computer holds the Worker's demand: it started there,
/// or it is using the Computer through a Computer Grant and its Action has not
/// finished. A Run that waits for the Computer's screen is the wait the stop
/// releases: no lease will settle it once the screen is gone, so it ends with
/// the screen. Every other wait (an answer, a Vault request) holds no demand and
/// resumes on its own, so the stop leaves it alone.
fn force_stop_ends_run(run: &neha_record::state::RunView, computer: Id) -> bool {
    match run.status {
        neha_record::state::RunStatus::Running => {
            run.computer == Some(computer)
                || run
                    .actions
                    .iter()
                    .any(|action| !action.finished && action.computer == Some(computer))
        }
        neha_record::state::RunStatus::Waiting => run
            .waiting
            .as_ref()
            .is_some_and(|waiting| waiting.computer == Some(computer)),
        neha_record::state::RunStatus::Queued
        | neha_record::state::RunStatus::Succeeded
        | neha_record::state::RunStatus::Failed
        | neha_record::state::RunStatus::Cancelled => false,
    }
}

/// Reads the Runs a forced stop of one Computer ends, in record order.
///
/// The projection names a Run's Computer and its unfinished Actions, but a Run
/// keeps the Worker's demand for a whole turn: after its last Action finished
/// it still holds the guard that would wake the Worker again, and a Run using
/// the Computer through a Computer Grant never names it at all. The runtime's
/// demand table is the only evidence of that hold, so its Runs are added by id.
/// A Run with no live projection is already gone, and a waiting Run has
/// released its demand, so neither is added.
fn runs_a_force_stop_ends(
    context: &CommandContext<'_>,
    state: &neha_record::state::State,
    computer: Id,
) -> Vec<neha_record::state::RunView> {
    let mut runs = state
        .runs
        .values()
        .filter(|run| force_stop_ends_run(run, computer))
        .cloned()
        .collect::<Vec<_>>();
    if let Some(worker) = context.worker {
        for run in worker.demanding_runs(computer) {
            let Some(view) = state.runs.get(&run) else {
                continue;
            };
            if view.status != neha_record::state::RunStatus::Running
                || runs.iter().any(|known| known.id == run)
            {
                continue;
            }
            runs.push(view.clone());
        }
    }
    runs.sort_by_key(|run| run.seq);
    runs
}

/// Ends the Runs a forced stop of one Computer ends, before the stop.
///
/// It follows the Run stop path the departure cleanup uses, scoped to one
/// Computer. It takes the Runs' admission and gate locks, so it must run before
/// the caller takes the Computer's lifecycle lock: holding that lock while a
/// Run's admission is awaited would nest the two lock families in the reverse
/// of the documented order.
///
/// The Runs are re-read under their gates, so a Run that ended or stopped
/// using this Computer while this waited is not ended again. Returns the Bots
/// whose pumps must wake to observe the end.
async fn stop_computer_runs(
    context: &CommandContext<'_>,
    computer: Id,
) -> Result<Vec<Id>, ApiError> {
    // A caller that spawned a task must have entered a command root: admits
    // and gates are ranked, and a task outside a root would take them
    // unchecked.
    #[cfg(all(debug_assertions, any(test, feature = "test-support")))]
    debug_assert!(
        crate::commands::in_lock_order_root(),
        "the Computer stop path must enter a command root before taking admits"
    );
    let (runs, bots) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let runs = runs_a_force_stop_ends(context, &state, computer);
        let mut bots = runs.iter().map(|run| run.bot).collect::<Vec<_>>();
        bots.sort_unstable();
        bots.dedup();
        (runs, bots)
    };
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let mut admits = Vec::with_capacity(bots.len());
    for bot in &bots {
        admits.push(context.runs.admit(*bot).await);
    }
    let mut gates = Vec::with_capacity(bots.len());
    for bot in &bots {
        gates.push(context.runs.gate(*bot).await);
    }
    let runs = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        runs_a_force_stop_ends(context, &state, computer)
            .into_iter()
            .filter(|run| bots.contains(&run.bot))
            .collect::<Vec<_>>()
    };
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    // The cancelled ends and the commands they settle commit together, so a
    // retry of this stop reads one end rather than a half-stopped set.
    let mut drafts = Vec::new();
    let mut confirmations = Vec::new();
    for run in &runs {
        let (mut ended, confirmation) = stop_end_events(context, run).await?;
        confirmations.extend(maybe_settle_legacy_command(
            run.settles_command,
            run.command,
            confirmation,
        ));
        drafts.append(&mut ended);
    }
    let mut identity = Vec::new();
    for run in &runs {
        identity.extend_from_slice(run.id.as_uuid().as_bytes());
    }
    // The key names the final set: a second force stop of the same Runs is the
    // same write, and one whose set changed is a different write.
    let command = Id::from_deterministic(
        0,
        &[
            b"computer-force-stop-runs",
            computer.as_uuid().as_bytes(),
            &identity,
        ],
    );
    let stopped = runs.iter().map(|run| run.id).collect::<Vec<_>>();
    append_confirming(
        context.store,
        command,
        format!("computer-force-stop-runs:{computer}"),
        drafts,
        Some(json!({"computer": computer, "runs": stopped})),
        confirmations,
    )
    .await?;
    let mut bots = runs.iter().map(|run| run.bot).collect::<Vec<_>>();
    bots.sort_unstable();
    bots.dedup();
    for run in &runs {
        context.runs.release_first_use_for_run(run.id);
    }
    Ok(bots)
}

/// Stops any Hosted Computer's worker for a Space Owner or Admin.
///
/// This is the escape hatch for a worker that must go down even while a run or
/// a watcher still holds it. The active Runs on the Computer end first, then
/// the screens and the reconnect grace a User holds, then its background
/// processes; the Worker stops only once nothing keeps it demanded, so the
/// force stop cannot be undone by its own demand. The lifecycle manager owns
/// the Worker's later state.
pub(crate) async fn computer_admin_stop(
    context: &CommandContext<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin stops managed Computers",
        ));
    }
    let view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?
    };
    if view.kind != "hosted" {
        return Err(ApiError::invalid_argument(
            "only a Hosted Computer runs a worker",
        ));
    }
    let worker = context
        .worker
        .ok_or_else(|| ApiError::invalid_argument("this Space does not run managed Computers"))?;
    if worker.always_on() {
        return Err(ApiError::invalid_argument(
            "this Space keeps Desktops awake",
        ));
    }
    // The Run cancel path takes the Run queue's admission and gate locks, so
    // it runs before the Computer's lifecycle lock is held: the two lock
    // families must never be nested the other way round.
    let queued = stop_computer_runs(context, computer).await?;
    let _lifecycle = worker.lock_lifecycle(computer).await;
    // A viewer or a reconnect grace still holding this Computer's screen is
    // demand the manager would read as work; the desktop is going away, so the
    // screen goes with it. No Run waits on it: they ended above.
    context.screens.release_computer(computer);
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    worker
        .stop(computer)
        .await
        .map_err(|error| ApiError::unavailable(format!("the Desktop could not stop: {error}")))?;
    crate::space::workers::archive::record_workspace_stop(context.store, Some(worker), computer)
        .await;
    context.links.notify_change(computer);

    Ok(Outcome {
        committed: None,
        result: json!({"computer": viewed_computer(
            &view,
            context.runtime,
            context.links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        )}),
        // The pumps wake after the command answers, so a cancelled Run
        // observes its end without the stop holding the lifecycle lock while
        // it waits.
        queued,
        events: Vec::new(),
    })
}

/// Deletes an empty Desktop and its Workspace.
pub(crate) async fn computer_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
) -> Result<Outcome, ApiError> {
    computer_delete_with_space(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        false,
        false,
    )
    .await
}

/// Deletes an empty Computer during a Member's trusted Space leave. The
/// ordinary command keeps the Space Computer undeletable; once its owner
/// leaves and their Bots are gone, the leave path recycles it like any other
/// Hosted Computer.
pub(crate) async fn computer_delete_for_member_leave(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
) -> Result<Outcome, ApiError> {
    computer_delete_with_space(
        context,
        account,
        command_id,
        fingerprint,
        computer,
        true,
        true,
    )
    .await
}

async fn computer_delete_with_space(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    allow_space: bool,
    remove_workspace_first: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A Bot create or move takes this lock too, so a Bot cannot join the
    // Desktop between the emptiness check and the deletion.
    let _assignment = context.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let kind = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        let kind = view.kind.clone();
        if !matches!(kind.as_str(), "hosted" | "ssh") {
            return Err(ApiError::invalid_argument(
                "only a Hosted or SSH Computer can be deleted",
            ));
        }
        if view.space && !allow_space {
            return Err(ApiError::invalid_argument(
                "the Space Computer cannot be deleted",
            ));
        }
        if bots_on(&state, computer) > 0 {
            let message = if kind == "ssh" {
                "move its Bots off the Computer before deleting it"
            } else {
                "move its Bots off the Desktop before deleting it"
            };
            return Err(ApiError::invalid_argument(message));
        }
        // An SSH Computer's credential is reached through a Grant too, so the
        // deletion waits until no Bot may still use it.
        if kind == "ssh" && !state.granted_bots(computer).is_empty() {
            return Err(ApiError::invalid_argument(
                "revoke the Bot's Computer Grant before deleting it",
            ));
        }
        kind
    };
    let pending_approvals = context
        .store
        .reader()
        .pending_approvals(None, false)
        .await
        .map_err(store_error)?;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let active_run = state.runs.values().any(|run| {
            run.status.is_active()
                && (run.computer == Some(computer)
                    || run
                        .actions
                        .iter()
                        .any(|action| action.computer == Some(computer)))
        });
        let pending_approval = pending_approvals.iter().any(|approval| {
            (approval.computer == computer || approval.transfer_from == Some(computer))
                && approval.decided.is_none()
                && !approval.expired
                && state
                    .runs
                    .get(&approval.run)
                    .is_some_and(|run| run.status.is_active())
        });
        if active_run || pending_approval {
            let message = if kind == "ssh" {
                "a Run is acting on this Computer; wait for it to finish and delete again"
            } else {
                "a granted Run is acting on this Desktop; wait for it to finish and delete again"
            };
            return Err(ApiError::invalid_argument(message));
        }
    }
    // A Hosted Computer's Workspace lives in its backend: a worker container's
    // volume or this process's sandbox. When neither is available the deletion
    // would skip the Supervisor, leave its Docker volume behind, and could
    // resolve a host directory that only shares the identifier. Refuse before
    // any side effect and let the operator retry once the backend returns.
    if kind == "hosted" && context.hosted == crate::computer::HostedBackend::Missing {
        return Err(ApiError::unavailable(
            "the container backend is offline; retry once it returns",
        ));
    }
    if let Some(row) = context
        .store
        .computer_workspace_archive(computer)
        .await
        .map_err(store_error)?
        && matches!(
            row.state,
            WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring
        )
    {
        return Err(ApiError::conflict(
            "this Computer's Workspace is being archived or restored; retry once it finishes",
        ));
    }
    let secret_write = if kind == "ssh" {
        context
            .secrets
            .delete_ssh_credential_write(computer)
            .map_err(|_| ApiError::internal("cannot remove the SSH credential"))?
    } else {
        context
            .secrets
            .delete_worker_token_write(computer)
            .map_err(|_| ApiError::internal("cannot remove the Worker token"))?
    };
    // The Computer's Workspace is about to disappear, so its background
    // processes end first. The cascade stops them while the channel still
    // exists, then removes the rows and the sealed launch rules.
    if let Some(cleanup) = crate::commands::bots::background_cleanup(context) {
        cleanup.computer(computer).await;
    }
    // The manager may have queued a reconcile for this Computer behind this
    // lock. Keep it until the deletion is committed: a task that acquires it
    // afterwards must read the record, find no Computer, and create nothing.
    let mut deleted_archive: Option<WorkspaceArchiveRow> = None;
    let _lifecycle = if kind == "hosted"
        && let Some(worker) = context.worker
    {
        let lifecycle = worker.lock_lifecycle(computer).await;
        let current = context
            .store
            .computer_workspace_archive(computer)
            .await
            .map_err(store_error)?;
        match current {
            Some(row) if row.state == WorkspaceArchiveState::Archived => {
                // An archived Computer's PVC is already gone (or residual);
                // the Supervisor delete is idempotent and clears a residual
                // volume. It is best effort: the record and archive object
                // are what the User asked to delete, and a stopped Supervisor
                // must not make an archived Workspace undeletable.
                if let Err(error) = worker.delete(computer, context.runtime).await {
                    tracing::warn!(
                        target: "neha::worker",
                        event = "worker.archive.delete_worker_failed",
                        computer_id = %computer,
                        error_message = scrub_error(&error).as_str(),
                        "a residual Worker volume could not be deleted with its archived Computer"
                    );
                }
                deleted_archive = Some(row);
            }
            Some(row)
                if matches!(
                    row.state,
                    WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring
                ) =>
            {
                return Err(ApiError::conflict(
                    "this Computer's Workspace is being archived or restored; retry once it \
                     finishes",
                ));
            }
            _ => {
                worker
                    .delete(computer, context.runtime)
                    .await
                    .map_err(|error| {
                        ApiError::unavailable(format!("the Desktop could not be deleted: {error}"))
                    })?;
            }
        }
        Some(lifecycle)
    } else {
        None
    };
    if kind == "hosted" && deleted_archive.is_none() {
        deleted_archive = context
            .store
            .computer_workspace_archive(computer)
            .await
            .map_err(store_error)?
            .filter(|row| row.state == WorkspaceArchiveState::Archived || row.object_key.is_some());
    }
    let workspace = if kind == "hosted" {
        let workspace = hosted_workspace(context, computer)?;
        if !context.hosted.is_worker() && remove_workspace_first {
            remove_computer_workspace(&workspace).map_err(|error| {
                ApiError::internal(format!(
                    "the departed Member's Computer Workspace could not be removed: {error}"
                ))
            })?;
        }
        Some(workspace)
    } else {
        None
    };
    // An SSH Computer's connection is forgotten before the deletion is
    // appended, so no action keeps a connection whose credential this command
    // is about to drop; a failed append costs only a redial. The change barrier
    // is held until the append has landed, so a probe or runtime snapshot
    // taken meanwhile waits instead of reading settings and a credential that
    // belong to a Computer halfway through being deleted.
    let _changing = if kind == "ssh" {
        Some(context.ssh.changing(computer).await)
    } else {
        None
    };
    if kind == "ssh" {
        context.ssh.evict(computer);
    }
    let draft = EventDraft::new(
        EventKind::ComputerDeleted,
        Author::User(account.id),
        json!({"computer": computer}),
    );
    let result = json!({"computer": computer, "owner": account.id});
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![secret_write],
    )
    .await?;
    if appended.existing {
        context.links.clear_metadata(computer);
        finish_hosted_delete(context, computer, deleted_archive).await;
        return recorded_outcome(context.store, command_id).await;
    }
    context.links.clear_metadata(computer);
    if kind == "hosted" {
        finish_hosted_delete(context, computer, deleted_archive).await;
    }
    if let Some(workspace) = workspace {
        if let Ok(mut runtime) = context.runtime.lock() {
            runtime.remove_hosted_workspace(computer);
        }
        // The worker is gone and the record no longer names the Desktop, so
        // its Workspace is a leftover. A failure to remove it leaves a
        // directory but must not undo the deletion.
        if !context.hosted.is_worker() && !remove_workspace_first {
            let _ = remove_computer_workspace(&workspace);
        }
    } else {
        // The credential is gone with the record; refresh the answer that
        // names the Computer.
        context.links.notify_change(computer);
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

fn remove_computer_workspace(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes a deleted Hosted Computer's archive object and ledger row.
///
/// The ComputerDeleted event is already durable when this runs: a failed S3
/// delete leaves only an unreferenced object under the Space prefix, which
/// the Space purge removes, and never resurrects Workspace data.
async fn finish_hosted_delete(
    context: &CommandContext<'_>,
    computer: Id,
    archived: Option<WorkspaceArchiveRow>,
) {
    // Order matters: clear the ledger row first, then delete the object best
    // effort. A failed object delete becomes an orphan cleaned by the retry
    // queue and Space purge, never an archived pointer to missing bytes. If
    // the ledger delete itself fails, keep the object so the pair stays
    // consistent for a later purge/retry.
    let ledger_cleared = match context
        .store
        .delete_computer_workspace_archive(computer)
        .await
    {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                target: "neha::worker",
                event = "worker.archive.forget_failed",
                computer_id = %computer,
                error_message = scrub_error(&error.to_string()).as_str(),
                "a deleted Computer's archive row could not be removed"
            );
            false
        }
    };
    if let Some(worker) = context.worker {
        worker.forget_workspace_archive(computer);
    }
    if ledger_cleared
        && let Some(key) = archived.and_then(|row| row.object_key)
        && let Some(worker) = context.worker
    {
        // Delete later in the manager's background retry/sweep; the delete
        // command never waits on S3 after its ledger row is gone.
        worker.queue_orphan_object(&key);
    }
}

/// How long a repeat of one reset command waits for the delivery that owns it.
///
/// The wait is bounded so a wedged delivery can never hold a client forever;
/// an expired wait answers a transient Conflict that the client may retry with
/// the same command id. It stays below the client's own command wait, so a
/// duplicate gets that clean answer instead of a bare timeout.
const RESET_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a takeover of an unsettled row waits for a possible remote owner.
///
/// The row may belong to another Space replica that is still running the same
/// reset after a reconnect. A brief poll catches the common case (its answer
/// lands) without stalling a genuine retry for long; cross-Pod safety rests on
/// single-owner Space lease fencing, drain handoff, and settling the command
/// row before releasing the reset mark.
const RESET_TAKEOVER_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The longest a claimed row with no owner in this process is polled before a
/// delivery answers a transient Conflict instead of clearing twice.
const RESET_CLAIM_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// What taking a reset command id in this Space process decided.
enum ResetClaim {
    /// This delivery owns the id until its guard drops.
    Owned(ResetClaimGuard),
    /// Another delivery in this Space owns the id; wake on this notification.
    Busy(Arc<tokio::sync::Notify>),
}

impl ResetClaim {
    /// Takes per-Space ownership of one reset command id, if free.
    fn acquire(runtime: &crate::state::SharedRuntime, command_id: Id) -> Self {
        let mut guard = runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.reset_claims.get(&command_id) {
            Some(notify) => ResetClaim::Busy(Arc::clone(notify)),
            None => {
                guard
                    .reset_claims
                    .insert(command_id, Arc::new(tokio::sync::Notify::new()));
                ResetClaim::Owned(ResetClaimGuard {
                    runtime: Arc::clone(runtime),
                    command_id,
                })
            }
        }
    }

    /// Returns whether this delivery still holds the id's current notification.
    ///
    /// A released id can be taken over by a new delivery with a new
    /// notification, so the wait must not use a notification that no longer
    /// belongs to the map: that wait would never be woken.
    fn is_current(
        runtime: &crate::state::SharedRuntime,
        command_id: Id,
        notify: &Arc<tokio::sync::Notify>,
    ) -> bool {
        let guard = runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .reset_claims
            .get(&command_id)
            .is_some_and(|current| Arc::ptr_eq(current, notify))
    }
}

/// Releases one per-Space reset claim and wakes a waiting duplicate.
struct ResetClaimGuard {
    runtime: crate::state::SharedRuntime,
    command_id: Id,
}

impl Drop for ResetClaimGuard {
    fn drop(&mut self) {
        let notify = {
            let mut guard = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.reset_claims.remove(&self.command_id)
        };
        if let Some(notify) = notify {
            // Wake every duplicate waiting on this id, not just one: each
            // re-reads the settled row (or takes the released id over) itself.
            notify.notify_waiters();
        }
    }
}

/// Polls a claimed reset command for its recorded answer, up to `budget`.
///
/// Returns `Ok(None)` when the budget expires with the row still unsettled.
/// Callers decide what that means: a delivery that lost the claim race answers
/// a retryable Conflict, while a takeover first gives another possible owner a
/// short grace period and then runs the reset itself.
async fn recorded_reset_within(
    context: &CommandContext<'_>,
    command_id: Id,
    account: &Account,
    computer: Id,
    budget: std::time::Duration,
) -> Result<Option<Outcome>, ApiError> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let record = context
            .store
            .command(command_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::internal("the claimed reset command vanished"))?;
        if record.result.is_some() {
            return reset_replayed(record, account, computer).map(Some);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(RESET_CLAIM_POLL).await;
    }
}

/// Why a reset operation still holds its Computer's mark.
enum ResetOwner {
    /// The caller owns cleanup; dropping before any side effect releases the
    /// mark and wakes the pumps.
    Caller,
    /// The local blocking clear owns both the clear and the wake.
    Local,
    /// The Supervisor tracker owns the mark; `true` once it is registered.
    Tracker(Arc<std::sync::atomic::AtomicBool>),
    /// The worker manager owns recovery: the mark stays until it settles.
    Handoff,
    /// The operation is settled: the mark was cleared and the pumps woken.
    Settled,
}

/// Owns a Computer's reset mark and the wake that follows its clear.
///
/// Cleanup follows ownership: a caller cancelled before any side effect
/// releases the mark; a dispatched local clear owns both steps and finishes
/// them even if the waiter is gone; a registered Supervisor tracker hands the
/// mark to the worker manager. A clear always happens before the wake so a
/// woken pump cannot observe the old mark.
struct ResetRun {
    runtime: crate::state::SharedRuntime,
    computer: Id,
    wake: Option<Arc<neha_bot::run::RunDeps>>,
    claimed_command: Option<Id>,
    owner: ResetOwner,
}

impl ResetRun {
    fn new(context: &CommandContext<'_>, computer: Id) -> Self {
        Self {
            runtime: context.runtime.clone(),
            computer,
            wake: context.run_wake.clone(),
            claimed_command: None,
            owner: ResetOwner::Caller,
        }
    }

    /// Notes that this delivery owns the claimed command row so a local
    /// definite failure or pre-effect cancel records a local retry hint.
    fn mark_claimed(&mut self, command_id: Id) {
        self.claimed_command = Some(command_id);
    }

    /// Clears the mark and then wakes the pumps.
    fn settle(&mut self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
        self.owner = ResetOwner::Settled;
    }

    /// Records a local definite failure, clears the mark, and wakes the pumps.
    fn settle_failed(&mut self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            if let Some(command_id) = self.claimed_command {
                runtime.mark_reset_failed(command_id);
            }
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
        self.owner = ResetOwner::Settled;
    }

    /// Leaves the mark for the worker manager, and wakes now so a queued run
    /// can be scheduled again; recovery wakes it once more after the clear.
    ///
    /// The unknown-outcome marker is what tells a same-id retry that the
    /// unsettled record row is in doubt, not a failed attempt: the retry must
    /// answer a transient Conflict until the manager resolves the doubt.
    fn handoff(&mut self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.mark_unknown_reset(self.computer);
        }
        self.owner = ResetOwner::Handoff;
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
    }

    /// Transfers clear, settlement, and wake to a non-cancellable owned task.
    fn into_local(mut self, command_id: Id) -> LocalReset {
        self.owner = ResetOwner::Local;
        LocalReset {
            runtime: self.runtime.clone(),
            computer: self.computer,
            command_id,
            wake: self.wake.clone(),
            done: false,
        }
    }

    /// Marks the Supervisor tracker as registered, so cancellation hands the
    /// mark to recovery instead of releasing it.
    fn track(&mut self, registered: Arc<std::sync::atomic::AtomicBool>) {
        self.owner = ResetOwner::Tracker(registered);
    }
}

impl Drop for ResetRun {
    fn drop(&mut self) {
        let release = match &self.owner {
            ResetOwner::Caller => true,
            ResetOwner::Tracker(registered) => {
                let registered = registered.load(std::sync::atomic::Ordering::SeqCst);
                if registered {
                    // A cancelled delivery whose Supervisor request may still
                    // run leaves an in-doubt result, exactly like an unknown
                    // answer: the manager owns the mark, and a same-id retry
                    // must not take the row over until it resolves.
                    if let Ok(mut runtime) = self.runtime.lock() {
                        runtime.mark_unknown_reset(self.computer);
                    }
                }
                !registered
            }
            ResetOwner::Local | ResetOwner::Handoff | ResetOwner::Settled => false,
        };
        if release {
            if let Ok(mut runtime) = self.runtime.lock() {
                if let Some(command_id) = self.claimed_command {
                    runtime.mark_reset_failed(command_id);
                }
                runtime.end_reset(self.computer);
            }
            if let Some(deps) = &self.wake {
                deps.plane.runs.wake_all_deps(deps);
            }
        }
    }
}

/// The owned local clear task's control of its Computer's reset mark.
struct LocalReset {
    runtime: crate::state::SharedRuntime,
    computer: Id,
    command_id: Id,
    wake: Option<Arc<neha_bot::run::RunDeps>>,
    done: bool,
}

impl LocalReset {
    /// Clears the mark and then wakes the pumps after the clear and settlement
    /// both succeeded.
    fn complete(mut self) {
        self.done = true;
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
    }

    /// Records a definite local clear failure, clears the mark, and wakes the
    /// pumps so a same-id retry can run immediately.
    fn complete_failed(mut self) {
        self.done = true;
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.mark_reset_failed(self.command_id);
            runtime.end_reset(self.computer);
        }
        if let Some(deps) = &self.wake {
            deps.plane.runs.wake_all_deps(deps);
        }
    }

    /// Keeps the reset mark and records doubt when settlement failed after the
    /// Workspace was cleared, so Runs stay out and retries answer Conflict.
    fn mark_unknown(mut self) {
        self.done = true;
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.mark_unknown_reset(self.computer);
        }
    }
}

impl Drop for LocalReset {
    fn drop(&mut self) {
        if !self.done
            && let Ok(mut runtime) = self.runtime.lock()
        {
            runtime.mark_unknown_reset(self.computer);
        }
    }
}

/// Returns the result of a reset this command id already recorded.
fn reset_replayed(
    record: neha_record_sql::store::CommandRecord,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    // Callers answer a settled record before reaching here. A NULL result that
    // arrives anyway belongs to a reset that is still running or was
    // interrupted, so the id stays usable and the answer says to retry.
    let Some(recorded) = record.result else {
        return Err(ApiError::conflict(
            "the reset this command started has no recorded answer yet; retry the same command",
        ));
    };
    if recorded.get("user") != Some(&json!(account.id))
        || recorded.get("computer") != Some(&json!(computer))
    {
        return Err(ApiError::forbidden(
            "a recorded reset belongs to another User or Computer",
        ));
    }
    Ok(Outcome {
        committed: None,
        result: recorded,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes every entry of a Workspace without following a symlink.
fn clear_workspace(path: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = entry.path();
        if file_type.is_dir() {
            std::fs::remove_dir_all(target)?;
        } else {
            std::fs::remove_file(target)?;
        }
    }

    Ok(())
}

/// Returns the Computer-local MCP server snapshot one owner may see.
///
/// A greeting is the only frame that lists configured servers, and only a
/// connected daemon that speaks the Computer MCP version reports one. `None`
/// means unknown — offline, older daemon, SSH, or a process-local Hosted
/// Computer with no daemon link — and is shown differently from a known empty
/// list.
pub(crate) fn computer_mcp_snapshot(
    kind: &str,
    computer: Id,
    links: &ComputerLinks,
) -> Option<Vec<neha::computer::McpServerInfo>> {
    if kind == "ssh" || !links.online(computer) {
        return None;
    }
    if links.channel_version(computer)? < neha::computer::COMPUTER_MCP_VERSION {
        return None;
    }
    Some(links.mcp_servers(computer))
}

/// Returns the `mcp.json` refusal this Computer's greeting reported, when the
/// owner may see it.
pub(crate) fn computer_mcp_error(
    kind: &str,
    computer: Id,
    links: &ComputerLinks,
) -> Option<String> {
    if kind == "ssh" || !links.online(computer) {
        return None;
    }
    if links.channel_version(computer)? < neha::computer::COMPUTER_MCP_VERSION {
        return None;
    }
    links.mcp_error(computer)
}

/// Returns a Computer as one User reads it through a Bot.
///
/// The owner's Workspace is where their machine keeps the Bot's files; a User
/// who does not own the Computer learns that it runs there, not the path. The
/// same rule covers an SSH Computer: a reader who is not its owner learns
/// whether it can be reached, not how to reach it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn viewed_computer_for(
    computer: &ComputerView,
    runtime: &crate::state::SharedRuntime,
    links: &ComputerLinks,
    ssh: &SshPool,
    worker: Option<&WorkerRuntime>,
    meter: Option<&std::sync::Arc<crate::compute_meter::ComputeMeter>>,
    owner: Id,
    viewer: Id,
) -> ComputerView {
    let mut view = viewed_computer(computer, runtime, links, ssh, worker, meter);
    if viewer != owner {
        view.workspace = String::new();
        // The owner's local MCP server names describe the owner's own machine,
        // and only its own connected daemon reports them.
        view.mcp_servers = None;
        view.mcp_error = None;
        // The host, the account, the pinned key, the sign-in method, and a
        // failure detail are the owner's alone. A reader of a shared Bot sees
        // only the coarse state a grant needs.
        view.ssh = None;
        view.ssh_status = view.ssh_status.map(|status| match status {
            SshStatus::Unreachable(_) => {
                SshStatus::Unreachable("the host could not be reached".to_owned())
            }
            status => status,
        });
    }

    if viewer != computer.owner || viewer != owner {
        view.screen_viewers = None;
    }
    view
}

/// Returns a Computer as a client sees it, with Hosted Compute runtime facts.
///
/// A real Computer is online only while its channel is up; the projection
/// cannot know that, so the runtime links answer for it. A managed Computer
/// runs inside the Space and is always online. The meter owns the awake-session
/// start and the Worker runtime owns the draining reason; both are
/// process-local observations the projection cannot hold, so they are overlaid
/// here rather than recorded.
pub(crate) fn viewed_computer(
    computer: &ComputerView,
    runtime: &crate::state::SharedRuntime,
    links: &ComputerLinks,
    ssh: &SshPool,
    worker: Option<&WorkerRuntime>,
    meter: Option<&std::sync::Arc<crate::compute_meter::ComputeMeter>>,
) -> ComputerView {
    let mut computer = computer.clone();
    // An SSH Computer is reached by this process rather than through a
    // channel, so the pool holds whether its last attempt worked. There is no
    // screen, viewer, app control, or worker phase to overlay.
    if computer.kind == "ssh" {
        let status = ssh.status(computer.id);
        computer.online = matches!(status, SshStatus::Connected | SshStatus::Ready);
        computer.ssh_status = Some(status);
        return computer;
    }
    if computer.kind == "hosted" {
        // N-1 and older records may name an absolute Hosted path. Hot keeps
        // that recorded value for replay compatibility, but this process's
        // derived root is the only path commands and clients may use. A
        // missing or locked runtime fails closed rather than trusting Hot.
        computer.workspace = runtime
            .lock()
            .ok()
            .and_then(|runtime| runtime.hosted_workspace(computer.id).cloned())
            .map(|workspace| workspace.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    // A process-local Hosted Computer is online whenever the Space is; a
    // worker-backed one is online only while its channel is up.
    let remote = computer.kind == "local" || (computer.kind == "hosted" && links.hosted_workers());
    computer.online = !remote || links.online(computer.id);
    // Only the machine's owner configured these servers; another viewer is
    // cleared in `viewed_computer_for`. Unknown stays `None` (offline, older
    // daemon, SSH, or a process-local Hosted Computer without a daemon link),
    // while an empty list means the connected Computer configured none.
    computer.mcp_servers = computer_mcp_snapshot(&computer.kind, computer.id, links);
    computer.mcp_error = computer_mcp_error(&computer.kind, computer.id, links);
    // The meter's session is the billing truth for a worker-backed Computer:
    // while one is open the Desktop is awake even if a replaced channel's
    // close event already reached the client.
    if computer.kind == "hosted"
        && links.hosted_workers()
        && meter.is_some_and(|meter| meter.awake_since(computer.id).is_some())
    {
        computer.online = true;
    }
    (computer.screen, computer.permissions) = links.screen(computer.id, &computer.kind);
    computer.app_control = links.app_control(computer.id, &computer.kind);
    // A worker-backed Desktop's list entry says what its runtime is doing:
    // asleep until a start is asked for, starting while the channel is on its
    // way, and awake once the channel is up. A process-local Hosted Computer
    // and a Local Computer have no worker phase and keep both flags false.
    if computer.kind == "hosted" && links.hosted_workers() {
        let phase = worker
            .map(|worker| worker.phase(computer.id))
            .unwrap_or(WorkerPhase::Asleep);
        let restoring = worker
            .filter(|worker| worker.is_workspace_restoring(computer.id))
            .is_some();
        computer.restoring = restoring.then_some(true);
        // An older client only knows the starting flag, so a restoring
        // Computer keeps it set while the optional restoring flag tells a
        // newer client which kind of start is in progress.
        computer.starting = !computer.online && (phase == WorkerPhase::Starting || restoring);
        computer.asleep = !computer.online && !computer.starting;
        if !computer.online
            && !computer.starting
            && worker.is_some_and(|worker| worker.has_start_failure(computer.id))
        {
            computer.start_failed = Some(true);
        }
    }
    // A real Computer declares which access its machine can serve. The links
    // keep the last declaration after it disconnects, so an offline machine
    // does not show a control its runtime refuses. Before the first handshake
    // of this Space process nothing is known, and unknown is shown as no
    // access: a control must not be offered until the machine says it works.
    if computer.kind == "local" {
        // A connected Local daemon reports the directory it actually serves:
        // an owner who changed it on the machine, or whose daemon opened a
        // newer one, sees the live path before the record catches up.
        if let Some(reported) = links
            .link(computer.id)
            .and_then(|link| link.reported_workspace())
        {
            computer.workspace = reported;
        }
        // A historical pause record folds to the current policy: a view never
        // names the retired `disabled`.
        computer.execution_policy = computer
            .execution_policy
            .map(neha::record::LocalExecutionPolicy::effective);
        computer.supports_local_viewing = links.supports_local_viewing(computer.id);
        computer.supports_local_control = links.supports_local_control(computer.id);
        computer.screen_viewers = Some(links.screen_viewers(computer.id));
        let known = links.access_capabilities(computer.id);
        let access = known
            .unwrap_or_else(|| AccessCapabilities::unsupported_for_workspace(&computer.workspace));
        computer.supports_grants = access.grants;
        computer.supports_full_access = access.full_access;
        computer.supports_cwd = access.supports_cwd;
        computer.path_style = neha_bot::computer_access::computer_path_style(
            &computer,
            None,
            known.map(|access| access.path_style),
        );
        // Unknown is not the same as an unsandboxed machine: a client shows
        // that it waits for the Computer instead of explaining user rights.
        computer.sandboxed = known.map(|access| access.sandboxed);
    }

    // A billed Desktop reports when its session opened and why it will stop.
    // Both facts are process-local; the record holds neither.
    if computer.kind == "hosted" && links.hosted_workers() {
        computer.awake_since = meter.and_then(|meter| meter.awake_since(computer.id));
        computer.draining_reason = worker.and_then(|worker| worker.draining_reason(computer.id));
    }

    computer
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
/// The answer is a `ComputerView`, whose `owner` is the account that paired
/// it; a result written before that check answered any caller, so it is
/// refused rather than replayed.
async fn replay_owned_computer(
    store: &dyn neha_record_sql::store::RecordBackend,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    let Some(record) = existing(store, command_id, fingerprint).await? else {
        return Ok(None);
    };
    let owner = record
        .result
        .as_ref()
        .and_then(|result| result.get("owner"))
        .and_then(Value::as_str)
        .and_then(|owner| owner.parse::<Id>().ok());
    if owner != Some(account.id) {
        return Err(ApiError::not_found("no such Computer"));
    }

    Ok(Some(existing_outcome(store, command_id, record).await?))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::fixtures::{TestSpace, account};
    use super::*;
    use serde_json::json;

    fn reset_run(runtime: &crate::state::SharedRuntime, computer: Id) -> ResetRun {
        ResetRun {
            runtime: Arc::clone(runtime),
            computer,
            wake: None,
            claimed_command: None,
            owner: ResetOwner::Caller,
        }
    }

    type ResetPause = (Arc<std::sync::Barrier>, Arc<std::sync::Barrier>);

    static LOCAL_RESET_PAUSES: std::sync::LazyLock<std::sync::Mutex<HashMap<Id, ResetPause>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

    pub(super) fn maybe_pause_local_reset(computer: Id) {
        let pair = LOCAL_RESET_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&computer);
        if let Some((entered, release)) = pair {
            entered.wait();
            release.wait();
        }
    }

    fn pause_local_reset(computer: Id) -> (Arc<std::sync::Barrier>, Arc<std::sync::Barrier>) {
        let entered = Arc::new(std::sync::Barrier::new(2));
        let release = Arc::new(std::sync::Barrier::new(2));
        LOCAL_RESET_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(computer, (Arc::clone(&entered), Arc::clone(&release)));
        (entered, release)
    }

    #[test]
    fn reset_ownership_releases_or_hands_off_the_mark() {
        use std::sync::atomic::AtomicBool;

        let runtime: crate::state::SharedRuntime = Default::default();
        let computer = Id::new();
        let is_marked = |runtime: &crate::state::SharedRuntime| {
            runtime.lock().expect("runtime").is_resetting(computer)
        };

        // A caller cancelled before any side effect releases the mark.
        runtime.lock().expect("runtime").begin_reset(computer);
        drop(reset_run(&runtime, computer));
        assert!(!is_marked(&runtime));

        // A registered tracker keeps the mark for recovery.
        let registered = Arc::new(AtomicBool::new(true));
        runtime.lock().expect("runtime").begin_reset(computer);
        {
            let mut run = reset_run(&runtime, computer);
            run.track(Arc::clone(&registered));
        }
        assert!(is_marked(&runtime), "a tracked operation hands off");
        runtime.lock().expect("runtime").end_reset(computer);

        // An unregistered tracker is still the caller's to release.
        runtime.lock().expect("runtime").begin_reset(computer);
        {
            let mut run = reset_run(&runtime, computer);
            run.track(Arc::new(AtomicBool::new(false)));
        }
        assert!(!is_marked(&runtime));

        // A local clear owns the mark until it completes.
        runtime.lock().expect("runtime").begin_reset(computer);
        let local = reset_run(&runtime, computer).into_local(Id::new());
        assert!(is_marked(&runtime), "the blocking task owns the mark");
        local.complete();
        assert!(!is_marked(&runtime));

        // A settled operation is already clear.
        runtime.lock().expect("runtime").begin_reset(computer);
        reset_run(&runtime, computer).settle();
        assert!(!is_marked(&runtime));
    }

    async fn computer_space() -> (TestSpace, Account) {
        let space = TestSpace::open().await;
        let owner = Id::new();
        space
            .record(
                Id::new(),
                "computer-setup",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({}),
            )
            .await;
        let account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        (space, account)
    }

    fn create(name: &str) -> neha::surface::ComputerCreate {
        neha::surface::ComputerCreate {
            name: name.to_owned(),
            sharing: ComputerSharing::Exclusive,
        }
    }

    fn computer(kind: &str, workspace: &str) -> ComputerView {
        serde_json::from_value(json!({
            "id": Id::new(),
            "owner": Id::new(),
            "kind": kind,
            "online": false,
            "workspace": workspace,
            "name": "Test",
            "sharing": "shared",
            "space": false,
        }))
        .unwrap()
    }

    #[test]
    fn pairing_workspace_rules_refuse_roots_unc_relative_and_control_paths() {
        for refused in [
            r"\\server\share",
            "/",
            r"C:\",
            "project",
            "a/../b",
            "/Users/ada/\u{7}Neha",
            "",
        ] {
            assert!(
                normalize_pairing_workspace(refused).is_err(),
                "{refused:?} must be refused"
            );
        }
        for (raw, expected) in [
            ("/Users/ada/Neha", "/Users/ada/Neha"),
            ("/var/tmp/Neha ", "/var/tmp/Neha "),
            (r"C:\Users\Ada\Neha", r"C:\Users\Ada\Neha"),
            (r"\\?\C:\Users\Ada\Neha", r"C:\Users\Ada\Neha"),
        ] {
            assert_eq!(
                normalize_pairing_workspace(raw).unwrap(),
                expected,
                "{raw:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_local_view_folds_the_retired_paused_policy() {
        let (space, _account) = computer_space().await;
        let context = space.context();
        let mut local = computer("local", "/home/ada/Neha");
        local.execution_policy = Some(neha::record::LocalExecutionPolicy::Disabled);
        let links = ComputerLinks::new();
        let view = viewed_computer(
            &local,
            context.runtime,
            &links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        );
        let serialized = serde_json::to_value(&view).unwrap();
        assert_eq!(
            serialized["execution_policy"],
            json!("ask_every"),
            "a view never names the retired paused policy"
        );
    }

    #[tokio::test]
    async fn hosted_views_use_the_runtime_root_while_local_views_keep_the_recorded_path() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
        let ssh = neha_ssh::SshPool::new(secrets, neha_ssh::SshEgress::private_for_test());
        let hosted = computer("hosted", "/old/snapshot/workspace");
        let local = computer("local", "/machine/workspace");
        let runtime = crate::state::SharedRuntime::default();
        runtime
            .lock()
            .unwrap()
            .insert_hosted_workspace(hosted.id, PathBuf::from("/current/workspace"));
        let links = ComputerLinks::default();

        assert_eq!(
            viewed_computer(&hosted, &runtime, &links, &ssh, None, None).workspace,
            "/current/workspace"
        );
        assert_eq!(
            viewed_computer(&local, &runtime, &links, &ssh, None, None).workspace,
            "/machine/workspace"
        );
        runtime.lock().unwrap().remove_hosted_workspace(hosted.id);
        assert_eq!(
            viewed_computer(&hosted, &runtime, &links, &ssh, None, None).workspace,
            "",
            "a missing hosted root fails closed instead of trusting Hot"
        );
    }

    #[tokio::test]
    async fn viewed_computer_exposes_start_failed_only_when_asleep_after_failure() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
        let ssh = neha_ssh::SshPool::new(secrets, neha_ssh::SshEgress::private_for_test());
        let hosted = computer("hosted", "/workspace");
        let runtime = crate::state::SharedRuntime::default();
        let links = ComputerLinks::with_hosted_workers();
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();

        let asleep = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
        assert!(asleep.asleep);
        assert_eq!(asleep.start_failed, None);

        worker.set_start_failure_for_test(hosted.id, "container create failed");
        let failed = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
        assert!(failed.asleep);
        assert!(!failed.starting);
        assert_eq!(failed.start_failed, Some(true));

        worker.set_phase(hosted.id, WorkerPhase::Starting);
        let starting = viewed_computer(&hosted, &runtime, &links, &ssh, Some(&worker), None);
        assert!(starting.starting);
        assert_eq!(
            starting.start_failed, None,
            "an active retry hides the stale failure while starting"
        );
    }

    #[tokio::test]
    async fn a_failed_computer_create_rolls_back_its_runtime_workspace() {
        let (space, account) = computer_space().await;
        space.plane.store.refuse_next_append_matching_for_test("");

        let result = computer_create(
            &space.context(),
            &account,
            Id::new(),
            "create".to_owned(),
            create("Failed"),
        )
        .await;

        assert!(result.is_err());
        assert!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspaces
                .is_empty()
        );
        assert!(space.plane.state.read().unwrap().computers.is_empty());
    }

    #[tokio::test]
    async fn an_existing_command_rolls_back_the_uncommitted_runtime_workspace() {
        let (space, account) = computer_space().await;
        let space = Arc::new(space);
        let command = Id::new();
        let (reached, release) = crate::commands::pause_hosted_create_for_test(command);
        let first_space = Arc::clone(&space);
        let first_account = account.clone();
        let first = tokio::spawn(async move {
            computer_create(
                &first_space.context(),
                &first_account,
                command,
                "create".to_owned(),
                create("First"),
            )
            .await
        });

        tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
            .await
            .expect("the first create installed its runtime root");
        let first_computer = space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .keys()
            .next()
            .copied()
            .expect("the first runtime root");
        assert!(
            space
                .plane
                .store
                .claim_command(command, "create")
                .await
                .unwrap()
                .is_none()
        );
        space
            .plane
            .store
            .settle_command(command, json!({"owner": account.id}))
            .await
            .unwrap();

        release.notify_one();
        first.await.unwrap().unwrap();

        let runtime = space.plane.runtime.lock().unwrap();
        assert!(runtime.hosted_workspaces.is_empty());
        assert!(!runtime.hosted_workspaces.contains_key(&first_computer));
    }

    #[tokio::test]
    async fn deleting_a_hosted_computer_is_refused_while_its_container_backend_is_offline() {
        use std::time::Duration;

        use axum::Router;
        use axum::http::StatusCode;
        use axum::response::IntoResponse as _;
        use axum::routing::delete;

        let (space, account) = computer_space().await;
        let created = computer_create(
            &space.context(),
            &account,
            Id::new(),
            "create-offline".to_owned(),
            create("Offline"),
        )
        .await
        .unwrap();
        let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
        let host_workspace = space.home.workspace_dir(computer);
        assert!(host_workspace.is_dir());
        let record_before = space.plane.store.last_seq().await.unwrap();

        // A workers-disabled start installs no Hosted Workspace path.
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .clear();
        let error = match computer_delete(
            &space.context_without_hosted_backend(),
            &account,
            Id::new(),
            "delete-offline".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("a deletion without a backend is refused"),
            Err(error) => error,
        };
        assert!(
            error.message().contains("container backend is offline"),
            "{}",
            error.message()
        );
        assert_eq!(
            error.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "the refusal is retryable"
        );
        assert_eq!(
            space.plane.store.last_seq().await.unwrap(),
            record_before,
            "the refused deletion commits nothing"
        );
        assert!(
            space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&computer)
        );
        assert!(
            host_workspace.is_dir(),
            "the refused deletion leaves the directory with the same identifier alone"
        );
        assert!(
            space
                .plane
                .runtime
                .lock()
                .unwrap()
                .hosted_workspaces
                .is_empty(),
            "the refusal does not heal a host path for an offline backend"
        );

        // The container backend returns: the Supervisor deletes the Worker's
        // volume and the record commit proceeds.
        let deleted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorder = Arc::clone(&deleted);
        let supervisor = Router::new().route(
            "/v1/workers/{computer}",
            delete(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let recorder = Arc::clone(&recorder);
                    async move {
                        recorder.lock().unwrap().push(computer);
                        StatusCode::NO_CONTENT
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(async move {
            let _ = axum::serve(listener, supervisor).await;
        });
        let worker = crate::workers::WorkerRuntime::with_http(
            crate::workers::WorkerConfig::for_test(
                format!("http://{address}"),
                "supervisor-token",
                false,
                Duration::from_secs(1),
            ),
            Arc::new(reqwest::Client::new()),
        )
        .unwrap();
        let outcome = computer_delete(
            &space.context_with_worker(&worker),
            &account,
            Id::new(),
            "delete-online".to_owned(),
            computer,
        )
        .await
        .unwrap();
        supervisor_task.abort();

        assert_eq!(outcome.result["computer"], json!(computer));
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            [computer.to_string()],
            "the Worker volume is deleted through the Supervisor"
        );
        assert!(
            !space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&computer)
        );
    }

    #[tokio::test]
    async fn a_cancelled_size_change_closes_its_link_without_recording() {
        let (space, account) = computer_space().await;
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "computer-setup-hosted",
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": computer,
                        "owner": account.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                        "name": "Resizable",
                        "sharing": "exclusive",
                    }),
                )],
                json!({}),
            )
            .await;
        let links = crate::computer_link::ComputerLinks::with_hosted_workers();
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let mut context = space.context();
        context.links = &links;
        context.hosted = crate::computer::HostedBackend::Worker;
        let arguments = neha::surface::ComputerUpdate {
            computer,
            sharing: Some(ComputerSharing::Exclusive),
            workspace: None,
            screen_geometry: Some(neha::record::ScreenGeometry::Hd),
        };
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "computer-update:cancelled".to_owned(),
            arguments,
        ));
        let frame = tokio::select! {
            frame = outgoing.recv() => frame,
            result = &mut update => {
                panic!("the command completed before its ack: ok={}", result.is_ok())
            }
        };
        assert!(
            matches!(
                frame,
                Some(neha_computer::channel::HostFrame::SetScreenGeometry { .. })
            ),
            "the command sent its size request: {frame:?}"
        );
        // A client that goes away cancels the command while it waits for the
        // ack. The drop guard closes the link and nothing is recorded.
        drop(update);
        assert!(
            !links.online(computer),
            "the cancelled command closes the link"
        );
        assert!(link.is_closed());
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].screen_geometry,
            None
        );
    }

    #[tokio::test]
    async fn deleting_a_hosted_computer_removes_its_worker_token_atomically() {
        let space = TestSpace::open().await;
        let owner = account(true);
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "seed-computer",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": space.home.root().join("workspaces").join(computer.to_string()).display().to_string(),
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let _token = space.plane.secrets.worker_token(computer).await.unwrap();
        let secret_name = format!("worker:{computer}");
        assert!(
            space
                .plane
                .store
                .secret(&secret_name)
                .await
                .unwrap()
                .is_some()
        );

        let context = space.context();
        let before = space.plane.store.last_seq().await.unwrap();
        space
            .plane
            .store
            .refuse_next_append_before_commit_for_test("computer-delete:rollback");
        assert!(
            computer_delete(
                &context,
                &owner,
                Id::new(),
                "computer-delete:rollback".to_owned(),
                computer,
            )
            .await
            .is_err()
        );
        assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
        assert!(
            space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&computer)
        );
        assert!(
            space
                .plane
                .store
                .secret(&secret_name)
                .await
                .unwrap()
                .is_some(),
            "a rolled-back Computer deletion keeps its Worker token"
        );

        computer_delete(
            &context,
            &owner,
            Id::new(),
            "computer-delete:ok".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert!(
            !space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&computer)
        );
        assert_eq!(
            space.plane.store.secret(&secret_name).await.unwrap(),
            None,
            "deleting a Hosted Computer deletes its Worker token in the same transaction"
        );
    }

    #[tokio::test]
    async fn local_reset_settle_failure_keeps_the_mark_and_prevents_duplicate_clear() {
        let (space, account) = computer_space().await;
        let created = computer_create(
            &space.context(),
            &account,
            Id::new(),
            "create-local-settle".to_owned(),
            create("LocalSettle"),
        )
        .await
        .unwrap();
        let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
        let workspace = space.home.workspace_dir(computer);
        std::fs::write(workspace.join("old.txt"), "before").unwrap();

        let command_id = Id::new();
        crate::workers::fail_next_reset_settle_for_test(command_id);
        let error = match computer_reset(
            &space.context(),
            &account,
            command_id,
            "reset-local-settle".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("a failed settle_command returns an error"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Internal);

        // The clear already ran, so the Computer must stay reserved with doubt
        // recorded rather than waking Runs while `commands.result` is still NULL.
        assert!(!workspace.join("old.txt").exists());
        {
            let runtime = space.plane.runtime.lock().unwrap();
            assert!(runtime.is_resetting(computer));
            assert!(runtime.is_unknown_reset(computer));
        }
        assert!(
            space
                .plane
                .store
                .command(command_id)
                .await
                .unwrap()
                .expect("command row claimed")
                .result
                .is_none()
        );

        // A same-id retry must answer Conflict instead of wiping the Workspace
        // a second time.
        std::fs::write(workspace.join("marker.txt"), "must-survive").unwrap();
        let retry = match computer_reset(
            &space.context(),
            &account,
            command_id,
            "reset-local-settle".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("same-id retry must not wipe an unsettled cleared Workspace"),
            Err(error) => error,
        };
        assert_eq!(retry.code(), ErrorCode::Conflict);
        assert!(workspace.join("marker.txt").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelling_a_local_reset_still_settles_before_releasing_the_computer() {
        let (space, account) = computer_space().await;
        let space = Arc::new(space);
        let created = computer_create(
            &space.context(),
            &account,
            Id::new(),
            "create-local-cancel".to_owned(),
            create("LocalCancel"),
        )
        .await
        .unwrap();
        let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();
        let workspace = space.home.workspace_dir(computer);
        std::fs::write(workspace.join("old.txt"), "before").unwrap();

        let (entered, release) = pause_local_reset(computer);
        let command_id = Id::new();
        let runner_space = Arc::clone(&space);
        let runner_account = account.clone();
        let task = tokio::spawn(async move {
            computer_reset(
                &runner_space.context(),
                &runner_account,
                command_id,
                "reset-local-cancel".to_owned(),
                computer,
            )
            .await
        });

        // Wait until the blocking clear has started, then cancel the caller.
        tokio::task::spawn_blocking(move || entered.wait())
            .await
            .unwrap();
        task.abort();
        let _ = task.await;
        assert!(
            space.plane.runtime.lock().unwrap().is_resetting(computer),
            "cancelling the awaiter must not release the Computer mid-clear"
        );

        // Let the owned task finish clearing and settling.
        tokio::task::spawn_blocking(move || release.wait())
            .await
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while space.plane.runtime.lock().unwrap().is_resetting(computer) {
            assert!(
                std::time::Instant::now() < deadline,
                "the owned local clear task did not finish and release the mark"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            !space
                .plane
                .runtime
                .lock()
                .unwrap()
                .is_unknown_reset(computer)
        );
        let recorded = space
            .plane
            .store
            .command(command_id)
            .await
            .unwrap()
            .expect("the command row exists")
            .result
            .expect("the owned task settled the command row before releasing the mark");
        assert_eq!(recorded["computer"], json!(computer));

        // A same-id retry replays that settled answer without clearing new files.
        std::fs::write(workspace.join("new.txt"), "keep").unwrap();
        let replayed = computer_reset(
            &space.context(),
            &account,
            command_id,
            "reset-local-cancel".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert_eq!(replayed.result, recorded);
        assert!(workspace.join("new.txt").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelling_a_worker_reset_marks_unknown_under_lifecycle_without_poisoning() {
        use axum::routing::get;
        use axum::{Json, Router};

        let (space, account) = computer_space().await;
        let space = Arc::new(space);
        let created = computer_create(
            &space.context(),
            &account,
            Id::new(),
            "create-worker-cancel".to_owned(),
            create("WorkerCancel"),
        )
        .await
        .unwrap();
        let computer: Id = serde_json::from_value(created.result["id"].clone()).unwrap();

        let entered = Arc::new(tokio::sync::Notify::new());
        let hold = Arc::new(tokio::sync::Notify::new());
        let entered_route = Arc::clone(&entered);
        let hold_route = Arc::clone(&hold);
        let supervisor = Router::new().route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 1})) }).post(move || {
                let entered_route = Arc::clone(&entered_route);
                let hold_route = Arc::clone(&hold_route);
                async move {
                    entered_route.notify_one();
                    hold_route.notified().await;
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 2})),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(async move {
            let _ = axum::serve(listener, supervisor).await;
        });
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            format!("http://{address}"),
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();

        let reset_space = Arc::clone(&space);
        let reset_worker = Arc::clone(&worker);
        let reset_account = account.clone();
        let reset_task = tokio::spawn(async move {
            computer_reset(
                &reset_space.context_with_worker(&reset_worker),
                &reset_account,
                Id::new(),
                "reset-worker-cancel".to_owned(),
                computer,
            )
            .await
        });

        // Wait until `_lifecycle` is held and the Supervisor tracker is registered.
        tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
            .await
            .expect("the reset POST reached the Supervisor");

        // Queue a recovery-like task on the Computer's lifecycle lock so it runs
        // the instant `computer_reset` releases `_lifecycle` on cancellation.
        let recovery_space = Arc::clone(&space);
        let recovery_worker = Arc::clone(&worker);
        let recovery = tokio::spawn(async move {
            let _lifecycle = recovery_worker.lock_lifecycle(computer).await;
            let mut runtime = recovery_space.plane.runtime.lock().unwrap();
            let was_unknown = runtime.is_unknown_reset(computer);
            runtime.end_reset(computer);
            was_unknown
        });
        tokio::task::yield_now().await;

        // Abort `computer_reset`: `ResetRun::drop` must mark `unknown_resets`
        // BEFORE `_lifecycle` drops so `recovery`'s `end_reset` clears it cleanly.
        reset_task.abort();
        let _ = reset_task.await;
        let saw_unknown = tokio::time::timeout(std::time::Duration::from_secs(5), recovery)
            .await
            .expect("recovery acquired lifecycle")
            .unwrap();
        assert!(
            saw_unknown,
            "ResetRun::drop must mark unknown_resets while _lifecycle is still held"
        );
        {
            let runtime = space.plane.runtime.lock().unwrap();
            assert!(!runtime.is_resetting(computer));
            assert!(
                !runtime.is_unknown_reset(computer),
                "cancellation drop order must never poison unknown_resets after end_reset"
            );
        }

        hold.notify_one();
        supervisor_task.abort();
    }

    #[tokio::test]
    async fn reset_claims_are_isolated_per_space() {
        let (space_a, _account_a) = computer_space().await;
        let (space_b, account_b) = computer_space().await;
        let created_b = computer_create(
            &space_b.context(),
            &account_b,
            Id::new(),
            "create-space-b".to_owned(),
            create("SpaceB"),
        )
        .await
        .unwrap();
        let computer_b: Id = serde_json::from_value(created_b.result["id"].clone()).unwrap();

        let shared_command_id = Id::new();
        let _claim_a = match ResetClaim::acquire(&space_a.plane.runtime, shared_command_id) {
            ResetClaim::Owned(guard) => guard,
            ResetClaim::Busy(_) => panic!("fresh Space claim must succeed"),
        };
        assert!(
            matches!(
                ResetClaim::acquire(&space_a.plane.runtime, shared_command_id),
                ResetClaim::Busy(_)
            ),
            "same Space still serializes duplicate deliveries of one command id"
        );

        // Space B using the exact same command id must not block on Space A.
        let outcome_b = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            computer_reset(
                &space_b.context(),
                &account_b,
                shared_command_id,
                "reset-space-b".to_owned(),
                computer_b,
            ),
        )
        .await
        .expect("Space B must not wait on Space A's reset claim")
        .unwrap();
        assert_eq!(outcome_b.result["computer"], json!(computer_b));
    }

    /// Seeds one Bot, its Chat, and one started Run of that Chat.
    fn started_run(computer: Id, bot: Id, chat: Id, run: Id, owner: Id) -> Vec<EventDraft> {
        let data = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        });
        // A seed records no command row, so the Run's end may settle none.
        let mut queued = data.clone();
        queued["settles_command"] = json!(false);
        vec![
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": format!("Bot {bot}"),
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
            EventDraft::new(EventKind::RunStarted, Author::Bot(bot), data).acting(owner),
        ]
    }

    /// A Worker runtime whose Supervisor records every Computer it is asked to
    /// stop, and the task serving it.
    #[allow(clippy::type_complexity)]
    async fn stopping_worker() -> (
        Arc<std::sync::Mutex<Vec<String>>>,
        Arc<crate::workers::WorkerRuntime>,
        tokio::task::JoinHandle<()>,
    ) {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::routing::post;

        let stops = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorder = Arc::clone(&stops);
        let supervisor = Router::new().route(
            "/v1/workers/{computer}/stop",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let recorder = Arc::clone(&recorder);
                    async move {
                        recorder.lock().unwrap().push(computer);
                        StatusCode::NO_CONTENT
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let supervisor_task = tokio::spawn(async move {
            let _ = axum::serve(listener, supervisor).await;
        });
        let worker = crate::workers::WorkerRuntime::with_http(
            crate::workers::WorkerConfig::for_test(
                format!("http://{address}"),
                "supervisor-token",
                false,
                std::time::Duration::from_secs(1),
            ),
            Arc::new(reqwest::Client::new()),
        )
        .unwrap();
        (stops, worker, supervisor_task)
    }

    /// Creates one shared Hosted Computer this Space owns.
    async fn shared_computer(space: &TestSpace, owner: &Account, name: &str) -> Id {
        let created = computer_create(
            &space.context(),
            owner,
            Id::new(),
            format!("create-{name}"),
            neha::surface::ComputerCreate {
                name: name.to_owned(),
                sharing: ComputerSharing::Shared,
            },
        )
        .await
        .unwrap();
        serde_json::from_value(created.result["id"].clone()).unwrap()
    }

    /// A forced stop ends the work that would wake the Computer again: the
    /// active Run, a Run waiting for its screen, the screens a viewer holds or
    /// may reconnect to, and every demand signal the manager reads before it
    /// starts a Worker. A Run waiting for an answer holds no demand and resumes
    /// on its own, so the stop leaves it alone.
    #[tokio::test]
    async fn a_forced_stop_ends_the_runs_and_screens_that_would_wake_the_computer() {
        let (space, owner) = computer_space().await;
        // Shared, so several Bots can work the same Computer.
        let computer = shared_computer(&space, &owner, "Box").await;
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let screen_bot = Id::new();
        let screen_chat = Id::new();
        let screen_run = Id::new();
        let approval_bot = Id::new();
        let approval_chat = Id::new();
        let approval_run = Id::new();
        let approval = Id::new();
        let mut drafts = started_run(computer, bot, chat, run, owner.id);
        drafts.extend(started_run(
            computer,
            screen_bot,
            screen_chat,
            screen_run,
            owner.id,
        ));
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::Bot(screen_bot),
                json!({"run": screen_run, "reason": "control", "computer": computer}),
            )
            .acting(owner.id),
        );
        drafts.extend(started_run(
            computer,
            approval_bot,
            approval_chat,
            approval_run,
            owner.id,
        ));
        drafts.push(
            EventDraft::new(
                EventKind::ApprovalRequested,
                Author::Bot(approval_bot),
                json!({
                    "approval": approval,
                    "run": approval_run,
                    "bot": approval_bot,
                    "computer": computer,
                    "chat": approval_chat,
                    "acting": owner.id,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-1",
                    "tool": "shell",
                    "arguments": {"command": "true"},
                    "summary": "shell: true",
                    "reason": "rule",
                    "rule": null,
                    "lasting_scope": null,
                    "cautions": ["not_undoable"],
                }),
            )
            .acting(owner.id),
        );
        space
            .record(Id::new(), "force-stop-runs", drafts, json!({}))
            .await;
        // A User holds this Computer's screen, and another viewer watches it:
        // both are demand the manager would keep the Worker for.
        let screens = &space.plane.screens;
        let held = screens.open(computer, bot, owner.id);
        screens.claim(&held.session).expect("the screen is free");
        let watching = screens.open(computer, bot, Id::new());

        let (stops, worker, supervisor_task) = stopping_worker().await;

        let outcome = crate::commands::command_root(computer_admin_stop(
            &space.context_with_worker(&worker),
            &owner,
            computer,
        ))
        .await
        .unwrap();
        supervisor_task.abort();

        assert_eq!(
            worker.phase(computer),
            WorkerPhase::Asleep,
            "the Worker is reported asleep once its stop answers"
        );
        assert!(
            outcome.committed.is_none(),
            "the stop answer itself commits no event"
        );
        assert_eq!(
            stops.lock().unwrap().as_slice(),
            [computer.to_string()],
            "the Supervisor is asked to stop the Worker exactly once"
        );
        {
            let state = space.plane.state.read().unwrap();
            assert!(
                !state.runs.contains_key(&run),
                "the Run working the Computer no longer holds the projection"
            );
            assert!(
                !state.runs.contains_key(&screen_run),
                "the Run waiting for the released screen ends with it"
            );
            assert_eq!(
                state.runs[&approval_run].status,
                neha_record::state::RunStatus::Waiting,
                "a Run waiting for an answer holds no demand and stays"
            );
            assert_eq!(state.runs[&approval_run].approval, Some(approval));
        }
        let mut ended = Vec::new();
        for event in space
            .plane
            .store
            .events_from(neha::seq::Seq::ZERO, 1000)
            .await
            .unwrap()
            .events
        {
            if event.kind == EventKind::RunFinished {
                assert_eq!(event.data["status"], json!("cancelled"));
                ended.push(event.data["run"].clone());
            }
        }
        assert_eq!(ended, [json!(run), json!(screen_run)]);
        let mut queued = vec![bot, screen_bot];
        queued.sort_unstable();
        assert_eq!(outcome.queued, queued, "only the ended Runs' Bots wake");
        assert!(*held.cancelled.borrow(), "the controlling viewer ends");
        assert!(*watching.cancelled.borrow(), "the watching viewer ends");
        assert!(screens.held_on(computer).is_empty());
        assert!(
            screens
                .watched_bots()
                .iter()
                .all(|(known, _)| *known != computer),
            "no viewer keeps watching a stopped Computer"
        );
        assert!(
            !crate::space::workers::computer_active(
                screens,
                worker.has_run_demand(computer),
                computer,
            ),
            "the manager reads no demand, so the stopped Computer cannot wake itself"
        );
    }

    /// A Run that finished its last Action still holds the Worker's demand for
    /// the rest of its turn, and a Run using the Computer through a Computer
    /// Grant never names it in the projection. Ending the stop's own demand
    /// means ending those Runs too; another Computer's demanding Run is not
    /// this stop's.
    #[tokio::test]
    async fn a_forced_stop_ends_a_run_that_only_holds_the_demand() {
        let (space, owner) = computer_space().await;
        let target = shared_computer(&space, &owner, "Target").await;
        let other = shared_computer(&space, &owner, "Other").await;
        let (bot_a, chat_a, run_a) = (Id::new(), Id::new(), Id::new());
        let (bot_demand, chat_demand, run_demand) = (Id::new(), Id::new(), Id::new());
        let (bot_other, chat_other, run_other) = (Id::new(), Id::new(), Id::new());
        let mut drafts = started_run(target, bot_a, chat_a, run_a, owner.id);
        drafts.extend(started_run(
            other,
            bot_demand,
            chat_demand,
            run_demand,
            owner.id,
        ));
        drafts.extend(started_run(
            other, bot_other, chat_other, run_other, owner.id,
        ));
        space
            .record(Id::new(), "force-stop-demand", drafts, json!({}))
            .await;

        let (stops, worker, supervisor_task) = stopping_worker().await;
        // The Run using the target finished its last Action but keeps the
        // turn's demand, exactly like a Run using it through a Grant.
        let demand = worker.acquire_run_demand(target, run_demand, owner.id);
        let elsewhere = worker.acquire_run_demand(other, run_other, owner.id);

        crate::commands::command_root(computer_admin_stop(
            &space.context_with_worker(&worker),
            &owner,
            target,
        ))
        .await
        .unwrap();
        supervisor_task.abort();

        assert_eq!(
            stops.lock().unwrap().as_slice(),
            [target.to_string()],
            "only the stopped Computer reaches the Supervisor"
        );
        {
            let state = space.plane.state.read().unwrap();
            assert!(
                !state.runs.contains_key(&run_a),
                "a Run working the Computer ends with the stop"
            );
            assert!(
                !state.runs.contains_key(&run_demand),
                "a Run that only holds the demand ends with the stop"
            );
            assert_eq!(
                state.runs[&run_other].status,
                neha_record::state::RunStatus::Running,
                "another Computer's demanding Run is not this stop's"
            );
        }
        let mut ended = Vec::new();
        for event in space
            .plane
            .store
            .events_from(neha::seq::Seq::ZERO, 1000)
            .await
            .unwrap()
            .events
        {
            if event.kind == EventKind::RunFinished {
                assert_eq!(event.data["status"], json!("cancelled"));
                ended.push(event.data["run"].clone());
            }
        }
        assert_eq!(ended, [json!(run_a), json!(run_demand)]);
        assert!(
            worker.has_run_demand(other),
            "the other Computer's demand is untouched"
        );
        // The cancelled Run's own task would drop the guard; the test holds it.
        drop(demand);
        assert!(!worker.has_run_demand(target));
        assert!(
            !crate::space::workers::computer_active(
                &space.plane.screens,
                worker.has_run_demand(target),
                target,
            ),
            "the manager reads no demand, so the stopped Computer cannot wake itself"
        );
        drop(elsewhere);
    }

    fn archived_computer_view(computer: Id, owner: Id) -> ComputerView {
        serde_json::from_value(json!({
            "id": computer,
            "owner": owner,
            "kind": "hosted",
            "online": false,
            "workspace": format!("workspaces/{computer}"),
            "name": "Desktop",
            "sharing": "exclusive",
            "space": false,
        }))
        .unwrap()
    }

    fn archived_row(
        computer: Id,
        state: neha_record_sql::store::archive::WorkspaceArchiveState,
        key: Option<String>,
        now: i64,
    ) -> neha_record_sql::store::archive::WorkspaceArchiveRow {
        neha_record_sql::store::archive::WorkspaceArchiveRow {
            computer_id: computer,
            state,
            last_awake_at: now - 10 * 86_400_000_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: key.clone(),
            sha256: key
                .as_ref()
                .map(|_| neha::blob::digest(b"archived-payload")),
            bytes: key.as_ref().map(|_| b"archived-payload".len() as i64),
            updated_at: now,
        }
    }

    async fn recording_delete_supervisor(
        status: Arc<std::sync::Mutex<axum::http::StatusCode>>,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        use axum::http::{Method, StatusCode, Uri};
        use axum::response::IntoResponse;
        use axum::routing::delete;
        use axum::{Json, Router};

        let calls: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let delete_calls = Arc::clone(&calls);
        let delete_status = Arc::clone(&status);
        let fallback_calls = Arc::clone(&calls);
        let app = Router::new()
            .route(
                "/v1/workers/{computer}",
                delete(
                    move |axum::extract::Path(computer): axum::extract::Path<String>| {
                        let calls = Arc::clone(&delete_calls);
                        let status = Arc::clone(&delete_status);
                        async move {
                            calls.lock().unwrap().push(format!("delete {computer}"));
                            let status = *status.lock().unwrap();
                            if status == StatusCode::NO_CONTENT {
                                return StatusCode::NO_CONTENT.into_response();
                            }
                            (status, Json(json!({"error": "delete refused"}))).into_response()
                        }
                    },
                ),
            )
            .fallback(move |method: Method, uri: Uri| {
                let calls = Arc::clone(&fallback_calls);
                async move {
                    calls
                        .lock()
                        .unwrap()
                        .push(format!("{method} {}", uri.path()));
                    (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response()
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}"), calls, task)
    }

    #[tokio::test]
    async fn an_archived_computer_resets_and_deletes_without_a_pvc() {
        use crate::workers::{WorkerConfig, WorkerRuntime};
        use axum::http::StatusCode;
        use neha_record_sql::store::archive::WorkspaceArchiveState;

        let (space, account) = computer_space().await;
        let computer = Id::new();
        space
            .plane
            .state
            .write()
            .unwrap()
            .computers
            .insert(computer, archived_computer_view(computer, account.id));
        let status = Arc::new(std::sync::Mutex::new(StatusCode::NO_CONTENT));
        let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            supervisor,
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        ))
        .unwrap();
        let (endpoint, objects) = neha_blob::test_fake_s3::fake_s3().await;
        let storage = crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "test".to_owned(),
            endpoint,
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs =
            neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
        let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
        let object = format!("test/{key}");
        objects
            .objects
            .lock()
            .unwrap()
            .insert(object.clone(), b"archived-payload".to_vec());
        let now = neha::time::Timestamp::now().as_microseconds();
        space
            .plane
            .store
            .upsert_workspace_archive(archived_row(
                computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                now,
            ))
            .await
            .unwrap();
        let mut context = space.context_with_worker(&worker);
        context.blobs = &blobs;

        // An archived reset clears the residual Supervisor volume, then the
        // ledger, then the object; no PVC is created and no restore/start runs.
        let outcome = computer_reset(
            &context,
            &account,
            Id::new(),
            "reset-archived".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert_eq!(outcome.result["computer"], json!(computer));
        assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
        assert!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            objects.len(&object).is_some(),
            "the obsolete object waits in the background delete queue"
        );
        assert!(
            worker
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == key),
            "the reset queues the object instead of waiting on S3"
        );
        assert!(
            space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&computer)
        );

        // A transfer in flight conflicts with reset and delete.
        space
            .plane
            .store
            .upsert_workspace_archive(archived_row(
                computer,
                WorkspaceArchiveState::Restoring,
                Some(key.clone()),
                now,
            ))
            .await
            .unwrap();
        let error = match computer_reset(
            &context,
            &account,
            Id::new(),
            "reset-restoring".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("a restoring Computer cannot be reset"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Conflict);
        let error = match computer_delete(
            &context,
            &account,
            Id::new(),
            "delete-restoring".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("a restoring Computer cannot be deleted"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Conflict);

        // An archived delete removes the Computer and its row even when the
        // Supervisor is unreachable; its object is removed best effort.
        objects
            .objects
            .lock()
            .unwrap()
            .insert(object.clone(), b"archived-payload".to_vec());
        space
            .plane
            .store
            .upsert_workspace_archive(archived_row(
                computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                now,
            ))
            .await
            .unwrap();
        let unreachable = WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        ))
        .unwrap();
        let mut delete_context = space.context_with_worker(&unreachable);
        delete_context.blobs = &blobs;
        computer_delete(
            &delete_context,
            &account,
            Id::new(),
            "delete-archived".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert!(
            !space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .contains_key(&computer)
        );
        assert!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            objects.len(&object).is_some(),
            "the delete queues the obsolete object for background removal"
        );
        assert!(
            unreachable
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == key),
            "the delete never waits on S3 after removing the Computer"
        );
        task.abort();
    }

    #[tokio::test]
    async fn an_archived_reset_fails_closed_on_residual_pvc_cleanup_failure_and_retries() {
        use crate::workers::{WorkerConfig, WorkerRuntime};
        use axum::http::StatusCode;
        use neha_record_sql::store::archive::WorkspaceArchiveState;

        let (space, account) = computer_space().await;
        let computer = Id::new();
        space
            .plane
            .state
            .write()
            .unwrap()
            .computers
            .insert(computer, archived_computer_view(computer, account.id));
        let status = Arc::new(std::sync::Mutex::new(StatusCode::CONFLICT));
        let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            supervisor,
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        ))
        .unwrap();
        let (endpoint, objects) = neha_blob::test_fake_s3::fake_s3().await;
        let storage = crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "test".to_owned(),
            endpoint,
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs =
            neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
        let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
        let object = format!("test/{key}");
        objects
            .objects
            .lock()
            .unwrap()
            .insert(object.clone(), b"archived-payload".to_vec());
        let now = neha::time::Timestamp::now().as_microseconds();
        space
            .plane
            .store
            .upsert_workspace_archive(archived_row(
                computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                now,
            ))
            .await
            .unwrap();
        let mut context = space.context_with_worker(&worker);
        context.blobs = &blobs;
        let command = Id::new();
        let error = match computer_reset(
            &context,
            &account,
            command,
            "reset-archived-fail".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("a failed residual cleanup must fail the reset"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Unavailable);
        assert_eq!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap()
                .state,
            WorkspaceArchiveState::Archived
        );
        assert!(objects.len(&object).is_some());
        assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
        assert!(
            space
                .plane
                .store
                .command(command)
                .await
                .unwrap()
                .unwrap()
                .result
                .is_none()
        );

        *status.lock().unwrap() = StatusCode::NO_CONTENT;
        let outcome = computer_reset(
            &context,
            &account,
            command,
            "reset-archived-fail".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert_eq!(outcome.result["computer"], json!(computer));
        assert!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            objects.len(&object).is_some(),
            "the object waits for the background delete after the retry succeeds"
        );
        assert!(
            worker
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == key),
            "the successful reset queues the object without waiting on S3"
        );
        task.abort();
    }

    #[tokio::test]
    async fn an_archived_reset_removes_the_ledger_before_s3_and_succeeds_when_s3_delete_fails() {
        use crate::workers::{WorkerConfig, WorkerRuntime};
        use axum::http::StatusCode;
        use neha_record_sql::store::archive::WorkspaceArchiveState;

        let (space, account) = computer_space().await;
        let computer = Id::new();
        space
            .plane
            .state
            .write()
            .unwrap()
            .computers
            .insert(computer, archived_computer_view(computer, account.id));
        let status = Arc::new(std::sync::Mutex::new(StatusCode::NO_CONTENT));
        let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            supervisor,
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        ))
        .unwrap();
        let (endpoint, objects) = neha_blob::test_fake_s3::fake_s3().await;
        objects.set_delete_failure(true);
        let storage = crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "test".to_owned(),
            endpoint,
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs =
            neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
        let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
        let object = format!("test/{key}");
        objects
            .objects
            .lock()
            .unwrap()
            .insert(object.clone(), b"archived-payload".to_vec());
        let now = neha::time::Timestamp::now().as_microseconds();
        space
            .plane
            .store
            .upsert_workspace_archive(archived_row(
                computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                now,
            ))
            .await
            .unwrap();
        let mut context = space.context_with_worker(&worker);
        context.blobs = &blobs;
        let outcome = computer_reset(
            &context,
            &account,
            Id::new(),
            "reset-archived-s3-fail".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert_eq!(outcome.result["computer"], json!(computer));
        assert!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .is_none()
        );
        assert!(objects.len(&object).is_some(), "the object is an orphan");
        assert!(
            worker
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == key)
        );
        assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
        task.abort();
    }

    #[tokio::test]
    async fn an_archived_reset_settles_the_ledger_and_command_atomically_and_retries() {
        use crate::workers::{WorkerConfig, WorkerRuntime};
        use axum::http::StatusCode;
        use neha_record_sql::store::archive::WorkspaceArchiveState;

        let (space, account) = computer_space().await;
        let computer = Id::new();
        space
            .plane
            .state
            .write()
            .unwrap()
            .computers
            .insert(computer, archived_computer_view(computer, account.id));
        let status = Arc::new(std::sync::Mutex::new(StatusCode::NO_CONTENT));
        let (supervisor, calls, task) = recording_delete_supervisor(Arc::clone(&status)).await;
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            supervisor,
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        ))
        .unwrap();
        let (endpoint, objects) = neha_blob::test_fake_s3::fake_s3().await;
        let storage = crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "test".to_owned(),
            endpoint,
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let blobs =
            neha_blob::blobs::Blobs::open_with_credentials(&storage, "test", "test").unwrap();
        let key = neha_blob::blobs::workspace_archive_key(computer, 1, "000000000001");
        let object = format!("test/{key}");
        objects
            .objects
            .lock()
            .unwrap()
            .insert(object.clone(), b"archived-payload".to_vec());
        let now = neha::time::Timestamp::now().as_microseconds();
        space
            .plane
            .store
            .upsert_workspace_archive(archived_row(
                computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                now,
            ))
            .await
            .unwrap();
        let mut context = space.context_with_worker(&worker);
        context.blobs = &blobs;
        let command = Id::new();
        fail_archived_reset_settle_for_test(computer);
        let error = match computer_reset(
            &context,
            &account,
            command,
            "reset-archived-atomic".to_owned(),
            computer,
        )
        .await
        {
            Ok(_) => panic!("an injected settle failure must fail the reset"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap()
                .state,
            WorkspaceArchiveState::Archived,
            "a failed atomic settle leaves the ledger row intact"
        );
        assert!(
            space
                .plane
                .store
                .command(command)
                .await
                .unwrap()
                .unwrap()
                .result
                .is_none(),
            "a failed atomic settle leaves the command pending"
        );
        assert_eq!(*calls.lock().unwrap(), vec![format!("delete {computer}")]);
        assert!(objects.len(&object).is_some());

        let outcome = computer_reset(
            &context,
            &account,
            command,
            "reset-archived-atomic".to_owned(),
            computer,
        )
        .await
        .unwrap();
        assert_eq!(outcome.result["computer"], json!(computer));
        assert!(
            space
                .plane
                .store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            space
                .plane
                .store
                .command(command)
                .await
                .unwrap()
                .unwrap()
                .result
                .is_some()
        );
        assert!(
            worker
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == key)
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![format!("delete {computer}"), format!("delete {computer}")],
            "the retry repeats only the idempotent Supervisor DELETE and succeeds"
        );
        assert!(objects.len(&object).is_some());
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| call.starts_with("delete ")),
            "no create, start, or restore call runs"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_restoring_computer_view_reports_the_optional_restoring_flag() {
        use crate::workers::{WorkerConfig, WorkerRuntime};
        use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

        let computer = Id::new();
        let owner = Id::new();
        let view = archived_computer_view(computer, owner);
        let runtime: crate::state::SharedRuntime = Default::default();
        let links = ComputerLinks::with_hosted_workers();
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "secret",
            false,
            std::time::Duration::from_secs(3600),
        ))
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let secrets = Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
        let ssh = neha_ssh::SshPool::new(
            secrets,
            neha_ssh::SshEgress::of(&crate::config::SecurityPolicy::default()),
        );
        let now = neha::time::Timestamp::now().as_microseconds();
        let active = viewed_computer(&view, &runtime, &links, &ssh, Some(&worker), None);
        assert_eq!(active.restoring, None, "an active Computer omits restoring");

        worker.set_workspace_archive_row(WorkspaceArchiveRow {
            computer_id: computer,
            state: WorkspaceArchiveState::Restoring,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some(neha_blob::blobs::workspace_archive_key(
                Id::new(),
                1,
                "000000000001",
            )),
            sha256: Some("digest".to_owned()),
            bytes: Some(1),
            updated_at: now,
        });
        let restoring = viewed_computer(&view, &runtime, &links, &ssh, Some(&worker), None);
        assert_eq!(restoring.restoring, Some(true));
        assert!(
            restoring.starting,
            "an older client that only knows starting still shows it as starting"
        );
        let serialized = serde_json::to_value(&restoring).unwrap();
        assert_eq!(serialized["restoring"], json!(true));
        let active_serialized = serde_json::to_value(&active).unwrap();
        assert!(
            active_serialized.get("restoring").is_none(),
            "an older client never sees the optional field when absent"
        );
    }

    /// Builds a hosted-Computer test context over a links table that offers
    /// Hosted screens, plus a helper for one geometry update.
    fn hosted_update_context<'a>(
        space: &'a TestSpace,
        links: &'a crate::computer_link::ComputerLinks,
    ) -> (CommandContext<'a>, Account) {
        let account = Account {
            id: Id::new(),
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        };
        let mut context = space.context();
        context.links = links;
        context.hosted = crate::computer::HostedBackend::Worker;
        (context, account)
    }

    #[tokio::test]
    async fn invalid_or_unauthorized_updates_do_not_create_or_contend_a_geometry_gate() {
        let space = TestSpace::open().await;
        let links = crate::computer_link::ComputerLinks::with_hosted_workers();
        let (context, owner) = hosted_update_context(&space, &links);
        let other = Account {
            id: Id::new(),
            display_name: "Eve".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let foreign = Id::new();
        let local = Id::new();
        let hosted_no_screen = Id::new();
        let real = Id::new();
        space
            .record(
                Id::new(),
                "computer-setup-precheck",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(other.id),
                        json!({
                            "computer": foreign,
                            "owner": other.id,
                            "kind": "hosted",
                            "workspace": "/tmp/foreign",
                            "name": "Victim",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": local,
                            "owner": owner.id,
                            "kind": "local",
                            "workspace": "/tmp/local",
                            "name": "Local",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": hosted_no_screen,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/no-screen",
                            "name": "No Screen",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": real,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/real",
                            "name": "Real",
                            "sharing": "shared",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let (frames, _outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        links.connect_with_version(
            hosted_no_screen,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration {
                available: Some(false),
                ..Default::default()
            },
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        // Hold the real Computer's gate: invalid updates must neither add an
        // entry nor wait on it.
        let held = space.plane.locks.screen_geometry(real).await;
        assert_eq!(space.plane.locks.screen_geometry_tracked_for_test(), 1);
        let update = |computer| neha::surface::ComputerUpdate {
            computer,
            sharing: Some(ComputerSharing::Shared),
            workspace: None,
            screen_geometry: Some(ScreenGeometry::Hd),
        };
        for (computer, expected, message) in [
            (Id::new(), ErrorCode::NotFound, "no such Computer"),
            (foreign, ErrorCode::NotFound, "no such Computer"),
            (
                local,
                ErrorCode::InvalidArgument,
                "only a Hosted Computer has a screen resolution",
            ),
            (
                hosted_no_screen,
                ErrorCode::InvalidArgument,
                "this Computer has no screen to resize",
            ),
        ] {
            let refused = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                computer_update(
                    &context,
                    &owner,
                    Id::new(),
                    format!("precheck:{}", Id::new()),
                    update(computer),
                ),
            )
            .await
            .expect("an invalid update is refused without taking or waiting on a gate");
            let Err(error) = refused else {
                panic!("an invalid update must be refused: ok={}", refused.is_ok());
            };
            assert_eq!(error.code(), expected, "{error}");
            assert_eq!(error.message(), message);
        }
        assert_eq!(
            space.plane.locks.screen_geometry_tracked_for_test(),
            1,
            "invalid, foreign, non-Hosted, and screenless updates create no gate entry"
        );
        drop(held);
    }

    #[tokio::test]
    async fn an_equal_tier_or_sharing_only_update_does_not_take_the_geometry_gate() {
        let space = TestSpace::open().await;
        let links = crate::computer_link::ComputerLinks::with_hosted_workers();
        let (context, owner) = hosted_update_context(&space, &links);
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "computer-setup-equal",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/equal",
                            "name": "Equal",
                            "sharing": "shared",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let equal = |sharing| neha::surface::ComputerUpdate {
            computer,
            sharing: Some(sharing),
            workspace: None,
            screen_geometry: Some(ScreenGeometry::Standard),
        };
        let refused = match computer_update(
            &context,
            &owner,
            Id::new(),
            "equal-tier".to_owned(),
            equal(ComputerSharing::Shared),
        )
        .await
        {
            Err(error) => error,
            Ok(_) => panic!("the requested Standard tier equals the unset Standard tier"),
        };
        assert_eq!(refused.code(), ErrorCode::InvalidArgument, "{refused}");
        assert_eq!(
            refused.message(),
            "the Computer already has that screen resolution"
        );
        assert_eq!(
            space.plane.locks.screen_geometry_tracked_for_test(),
            0,
            "an equal-tier request creates no gate entry"
        );

        // Hold the gate: an equal-tier refusal and a sharing-only update both
        // proceed without waiting for it.
        let held = space.plane.locks.screen_geometry(computer).await;
        assert_eq!(space.plane.locks.screen_geometry_tracked_for_test(), 1);
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            computer_update(
                &context,
                &owner,
                Id::new(),
                "equal-tier-held".to_owned(),
                equal(ComputerSharing::Shared),
            ),
        )
        .await
        .expect("the equal-tier refusal does not wait on the geometry gate");
        assert!(
            matches!(refused, Err(error) if error.code() == ErrorCode::InvalidArgument),
            "the equal-tier refusal is reported"
        );
        let shared = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            computer_update(
                &context,
                &owner,
                Id::new(),
                "sharing-only".to_owned(),
                neha::surface::ComputerUpdate {
                    computer,
                    sharing: Some(ComputerSharing::Exclusive),
                    workspace: None,
                    screen_geometry: None,
                },
            ),
        )
        .await
        .expect("a sharing-only update does not wait on the geometry gate")
        .expect("the sharing-only update commits");
        assert_eq!(shared.result["sharing"], "exclusive");
        assert_eq!(
            space.plane.locks.screen_geometry_tracked_for_test(),
            1,
            "only the test's held gate entry exists"
        );
        drop(held);
    }

    #[tokio::test]
    async fn a_concurrent_change_cannot_turn_an_ungated_equal_tier_into_a_resize() {
        let space = TestSpace::open().await;
        let links = crate::computer_link::ComputerLinks::with_hosted_workers();
        let (context, owner) = hosted_update_context(&space, &links);
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "computer-setup-race",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/race",
                            "name": "Race",
                            "sharing": "shared",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let command = Id::new();
        let (reached, release) = pause_geometry_precheck_for_test(command);
        let update = computer_update(
            &context,
            &owner,
            command,
            "race-update".to_owned(),
            neha::surface::ComputerUpdate {
                computer,
                sharing: Some(ComputerSharing::Exclusive),
                workspace: None,
                screen_geometry: Some(ScreenGeometry::Standard),
            },
        );
        let driver = async {
            reached.notified().await;
            // The tier changes while the update is paused after its precheck,
            // when it skipped the gate because Standard matched the unset tier.
            space
                .record(
                    Id::new(),
                    "concurrent-hd",
                    vec![
                        EventDraft::new(
                            EventKind::ComputerUpdated,
                            Author::User(owner.id),
                            json!({
                                "computer": computer,
                                "sharing": "shared",
                                "screen_geometry": "hd",
                            }),
                        )
                        .at_version(2),
                    ],
                    json!({}),
                )
                .await;
            release.notify_one();
        };
        let (result, ()) = tokio::join!(update, driver);
        let Err(error) = result else {
            panic!("the ungated update must not resize");
        };
        assert_eq!(error.code(), ErrorCode::Conflict, "{error}");
        assert_eq!(
            error.message(),
            "the Computer's screen size changed while this update was waiting; try again"
        );
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.computers[&computer].screen_geometry,
            Some(ScreenGeometry::Hd),
            "the concurrent change stays recorded"
        );
        assert_eq!(
            state.computers[&computer].sharing,
            ComputerSharing::Shared,
            "the refused update changed nothing"
        );
    }

    #[tokio::test]
    async fn a_size_change_rpc_does_not_hold_the_computer_assignment_lock() {
        let space = TestSpace::open().await;
        let links = crate::computer_link::ComputerLinks::with_hosted_workers();
        let (context, owner) = hosted_update_context(&space, &links);
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "computer-setup-resize-lock",
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/resize-lock",
                        "name": "Resizable",
                        "sharing": "exclusive",
                    }),
                )],
                json!({}),
            )
            .await;
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let command = Id::new();
        let mut update = Box::pin(computer_update(
            &context,
            &owner,
            command,
            "resize-lock".to_owned(),
            neha::surface::ComputerUpdate {
                computer,
                sharing: Some(ComputerSharing::Exclusive),
                workspace: None,
                screen_geometry: Some(ScreenGeometry::Hd),
            },
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetScreenGeometry { id, geometry }) => {
                    assert_eq!(geometry, ScreenGeometry::Hd);
                    id
                }
                other => panic!("expected the size request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its size request: ok={}", result.is_ok())
            }
        };

        // The ten-second RPC is waiting for its acknowledgement. The global
        // Computer-assignment lock must be free for other writers, while the
        // per-Computer screen-geometry gate stays held against screen actions.
        assert!(
            !space.plane.locks.computer_assignments_held_for_test(),
            "the size RPC must not hold the Computer-assignment lock"
        );
        let assignment = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            space.plane.locks.computer_assignments(),
        )
        .await;
        assert!(
            assignment.is_ok(),
            "another Computer writer can take the assignment lock during the size RPC"
        );
        drop(assignment);

        link.deliver(
            request,
            crate::computer_link::Answer::ScreenGeometryApplied { error: None },
        );
        update.await.expect("the acknowledged resize commits");
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.computers[&computer].screen_geometry,
            Some(ScreenGeometry::Hd),
            "the acknowledged size is recorded after the assignment lock is taken"
        );
    }
    /// Connects a channel for one test Computer, returning its link and the
    /// frames the Space sends so the test can answer them.
    fn connect_test_link(
        links: &crate::computer_link::ComputerLinks,
        computer: Id,
        version: u32,
    ) -> (
        Arc<ComputerLink>,
        tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame>,
    ) {
        let (frames, outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            version,
            None,
        );
        (link, outgoing)
    }

    async fn local_computer_space(workspace: &str) -> (TestSpace, Account, Id) {
        let (space, account) = computer_space().await;
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "local-computer-setup",
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": computer,
                        "owner": account.id,
                        "kind": "local",
                        "workspace": workspace,
                        "name": "Laptop",
                        "sharing": "shared",
                    }),
                )],
                json!({}),
            )
            .await;
        (space, account, computer)
    }

    fn workspace_update(computer: Id, workspace: Option<&str>) -> neha::surface::ComputerUpdate {
        neha::surface::ComputerUpdate {
            computer,
            sharing: None,
            workspace: workspace.map(ToOwned::to_owned),
            screen_geometry: None,
        }
    }

    #[tokio::test]
    async fn a_local_workspace_change_is_recorded_only_after_the_daemon_acknowledges_it() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, mut outgoing) =
            connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
        // A connected daemon reports the directory it served before the
        // change; the command's own answer must still name the new one.
        link.set_reported_workspace(Some("/home/ada/Neha".to_owned()));
        let mut context = space.context();
        context.links = &links;
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "workspace-change".to_owned(),
            workspace_update(computer, Some("/home/ada/Work")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/Work");
                    id
                }
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its workspace request: ok={}", result.is_ok())
            }
        };
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            "/home/ada/Neha",
            "the record waits for the daemon's acknowledgement"
        );
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/Work".to_owned()),
                error: None,
            },
        );
        let outcome = update.await.expect("the acknowledged change commits");
        assert_eq!(outcome.result["workspace"], "/home/ada/Work");
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            "/home/ada/Work"
        );
        assert_eq!(
            link.reported_workspace().as_deref(),
            Some("/home/ada/Work"),
            "the live link reports the canonical directory"
        );
        let event = outcome.events.last().expect("the recorded event");
        assert_eq!(event.kind, EventKind::ComputerUpdated);
        assert_eq!(event.version, 2);
        assert_eq!(event.data["workspace"], "/home/ada/Work");
    }

    #[tokio::test]
    async fn a_windows_workspace_acknowledgement_is_normalized_before_it_is_recorded() {
        let (space, account, computer) = local_computer_space(r"C:\Users\Ada\Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link = links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities {
                path_style: neha::folder::PathStyle::Windows,
                ..crate::computer_link::AccessCapabilities::SUPPORTED
            },
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let mut context = space.context();
        context.links = &links;
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "windows-workspace".to_owned(),
            workspace_update(computer, Some(r"C:\Users\Ada\Work")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, r"C:\Users\Ada\Work");
                    id
                }
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its workspace request: ok={}", result.is_ok())
            }
        };
        // A Windows daemon may acknowledge the directory with its verbatim
        // prefix; the record, event, result, and link keep the drive-letter
        // spelling of the same path.
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: Some(r"\\?\C:\Users\Ada\Work".to_owned()),
                error: None,
            },
        );
        let outcome = update
            .await
            .expect("the normalized acknowledgement commits");
        assert_eq!(outcome.result["workspace"], r"C:\Users\Ada\Work");
        let event = outcome.events.last().expect("the recorded event");
        assert_eq!(event.kind, EventKind::ComputerUpdated);
        assert_eq!(event.version, 2);
        assert_eq!(event.data["workspace"], r"C:\Users\Ada\Work");
        assert_eq!(
            link.reported_workspace().as_deref(),
            Some(r"C:\Users\Ada\Work")
        );
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            r"C:\Users\Ada\Work"
        );
    }

    #[tokio::test]
    async fn an_unusable_workspace_acknowledgement_is_refused_and_rolled_back() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, mut outgoing) =
            connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
        link.set_reported_workspace(Some("/home/ada/Neha".to_owned()));
        let mut context = space.context();
        context.links = &links;
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "workspace-unusable".to_owned(),
            workspace_update(computer, Some("/home/ada/Work")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/Work");
                    id
                }
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its workspace request: ok={}", result.is_ok())
            }
        };
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/Wo\u{7}rk".to_owned()),
                error: None,
            },
        );
        // The daemon acknowledged a path with a control character: the Space
        // refuses the record and restores the directory it kept.
        let rollback = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/Neha");
                    id
                }
                other => panic!("expected the rollback request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its rollback request: ok={}", result.is_ok())
            }
        };
        link.deliver(
            rollback,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/Neha".to_owned()),
                error: None,
            },
        );
        let error = match update.await {
            Err(error) => error,
            Ok(_) => panic!("an unusable acknowledgement must be refused"),
        };
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert!(
            error.message().contains("unusable working directory")
                && error.message().contains("control characters"),
            "{error}"
        );
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            "/home/ada/Neha"
        );
        assert_eq!(
            link.reported_workspace().as_deref(),
            Some("/home/ada/Neha"),
            "the link keeps the old reported directory"
        );
        assert!(links.online(computer));
    }

    #[tokio::test]
    async fn a_workspace_change_gate_is_per_computer() {
        let (space, account, first) = local_computer_space("/home/ada/Neha").await;
        let second = Id::new();
        space
            .record(
                Id::new(),
                "second-local-computer",
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": second,
                        "owner": account.id,
                        "kind": "local",
                        "workspace": "/home/ada/Other",
                        "name": "Other Laptop",
                        "sharing": "shared",
                    }),
                )],
                json!({}),
            )
            .await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, mut outgoing) =
            connect_test_link(&links, second, neha_computer::channel::CHANNEL_VERSION);
        let mut context = space.context();
        context.links = &links;
        // Hold one Computer's workspace gate: another Computer's change must
        // not wait on it, nor on the global assignment lock during its RPC.
        let held = space.plane.locks.workspace_change(first).await;
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "other-computer-workspace".to_owned(),
            workspace_update(second, Some("/home/ada/OtherWork")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/OtherWork");
                    id
                }
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the second Computer waited on another Computer's gate: ok={}", result.is_ok())
            }
        };
        assert!(
            !space.plane.locks.computer_assignments_held_for_test(),
            "the workspace RPC must not hold the Computer-assignment lock"
        );
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/OtherWork".to_owned()),
                error: None,
            },
        );
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), update)
            .await
            .expect("the other Computer's change finishes")
            .expect("the change commits");
        assert_eq!(outcome.result["workspace"], "/home/ada/OtherWork");
        assert_eq!(
            link.reported_workspace().as_deref(),
            Some("/home/ada/OtherWork")
        );
        drop(held);
    }

    #[tokio::test]
    async fn a_failed_workspace_record_rolls_the_daemon_back() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, mut outgoing) =
            connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
        let mut context = space.context();
        context.links = &links;
        space
            .plane
            .store
            .refuse_next_append_matching_for_test("workspace-rollback");
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "workspace-rollback".to_owned(),
            workspace_update(computer, Some("/home/ada/Work")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/Work");
                    id
                }
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its workspace request: ok={}", result.is_ok())
            }
        };
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/Work".to_owned()),
                error: None,
            },
        );
        // The record append fails after the daemon applied the change: the
        // Space restores the recorded directory before answering the error.
        let rollback = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/Neha");
                    id
                }
                other => panic!("expected the rollback request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its rollback request: ok={}", result.is_ok())
            }
        };
        link.deliver(
            rollback,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/Neha".to_owned()),
                error: None,
            },
        );
        let error = match update.await {
            Err(error) => error,
            Ok(_) => panic!("the failed record answers an error"),
        };
        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            "/home/ada/Neha"
        );
        assert_eq!(
            link.reported_workspace(),
            None,
            "a failed record publishes no new reported directory"
        );
        assert!(
            links.online(computer),
            "a successful rollback keeps the channel connected"
        );
    }

    #[tokio::test]
    async fn a_refused_workspace_rollback_disconnects_the_channel() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, mut outgoing) =
            connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
        let mut context = space.context();
        context.links = &links;
        space
            .plane
            .store
            .refuse_next_append_matching_for_test("workspace-disconnect");
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "workspace-disconnect".to_owned(),
            workspace_update(computer, Some("/home/ada/Work")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, .. }) => id,
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its workspace request: ok={}", result.is_ok())
            }
        };
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: Some("/home/ada/Work".to_owned()),
                error: None,
            },
        );
        let rollback = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                    assert_eq!(workspace, "/home/ada/Neha");
                    id
                }
                other => panic!("expected the rollback request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its rollback request: ok={}", result.is_ok())
            }
        };
        // The daemon refuses the restore: the Space closes the channel so its
        // next greeting and bind use the recorded directory again.
        link.deliver(
            rollback,
            Answer::WorkspaceUpdated {
                workspace: None,
                error: Some("cannot restore".to_owned()),
            },
        );
        let error = match update.await {
            Err(error) => error,
            Ok(_) => panic!("the failed record answers an error"),
        };
        assert_eq!(error.code(), ErrorCode::Internal);
        assert!(!links.online(computer), "the un-restored channel is closed");
        assert!(link.is_closed());
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            "/home/ada/Neha"
        );
    }

    #[tokio::test]
    async fn a_local_workspace_change_refuses_bad_paths_offline_daemons_and_old_versions() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let mut context = space.context();
        context.links = &links;

        // Static path checks run before any daemon request, even while offline.
        for (path, message) in [
            ("/", "a working directory cannot be a root directory"),
            (
                "relative/work",
                "a working directory must be an absolute path",
            ),
            (
                "/home/ada/../etc",
                "a working directory cannot contain `..`",
            ),
            (
                "/home/ada/\u{7}work",
                "a working directory cannot contain control characters",
            ),
        ] {
            let error = computer_update(
                &context,
                &account,
                Id::new(),
                format!("invalid:{path}"),
                workspace_update(computer, Some(path)),
            )
            .await
            .err()
            .expect("an invalid working directory is refused");
            assert_eq!(error.code(), ErrorCode::InvalidArgument, "{path}: {error}");
            assert!(error.message().contains(message), "{path}: {error}");
        }
        // A Local update that names no directory changes nothing.
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "missing-workspace".to_owned(),
            workspace_update(computer, None),
        )
        .await
        .err()
        .expect("a Local update needs a working directory");
        assert_eq!(
            error.message(),
            "a Local Computer update needs a working directory change"
        );
        // Offline: no daemon can apply the change.
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "offline".to_owned(),
            workspace_update(computer, Some("/home/ada/Work")),
        )
        .await
        .err()
        .expect("an offline Local Computer refuses the change");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert_eq!(
            error.message(),
            "This computer is offline. Connect it before changing its working directory."
        );

        // An older daemon cannot receive the request.
        let (old, mut old_outgoing) = connect_test_link(
            &links,
            computer,
            neha_computer::channel::CHANNEL_VERSION - 1,
        );
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "old-daemon".to_owned(),
            workspace_update(computer, Some("/home/ada/Work")),
        )
        .await
        .err()
        .expect("an older daemon refuses the change");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert!(error.message().contains("older channel version"), "{error}");
        assert!(
            old_outgoing.try_recv().is_err(),
            "no workspace frame is sent to an older daemon"
        );
        links.disconnect(&old);

        // A Windows Local Computer uses its own path style.
        let windows = Id::new();
        space
            .record(
                Id::new(),
                "windows-local-setup",
                vec![EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": windows,
                        "owner": account.id,
                        "kind": "local",
                        "workspace": "C:\\Users\\Ada\\Neha",
                        "name": "Desktop",
                        "sharing": "shared",
                    }),
                )],
                json!({}),
            )
            .await;
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "windows-root".to_owned(),
            workspace_update(windows, Some("C:\\")),
        )
        .await
        .err()
        .expect("a drive root is refused");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert!(
            error.message().contains("cannot be a drive root"),
            "{error}"
        );
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "windows-offline".to_owned(),
            workspace_update(windows, Some("C:\\Users\\Ada\\Work")),
        )
        .await
        .err()
        .expect("the Windows path is accepted and reaches the offline check");
        assert!(error.message().contains("offline"), "{error}");
    }

    #[tokio::test]
    async fn a_daemons_workspace_refusal_is_passed_through_without_recording() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, mut outgoing) =
            connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
        let mut context = space.context();
        context.links = &links;
        let mut update = Box::pin(computer_update(
            &context,
            &account,
            Id::new(),
            "daemon-refuses".to_owned(),
            workspace_update(computer, Some("/mnt/usb/Neha")),
        ));
        let request = tokio::select! {
            frame = outgoing.recv() => match frame {
                Some(neha_computer::channel::HostFrame::SetWorkspace { id, .. }) => id,
                other => panic!("expected the workspace request, got {other:?}"),
            },
            result = &mut update => {
                panic!("the update ended before its workspace request: ok={}", result.is_ok())
            }
        };
        link.deliver(
            request,
            Answer::WorkspaceUpdated {
                workspace: None,
                error: Some(
                    "working directory /mnt/usb/Neha is unavailable: the disk is not connected"
                        .to_owned(),
                ),
            },
        );
        let error = update.await.err().expect("the refusal is reported");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert_eq!(
            error.message(),
            "working directory /mnt/usb/Neha is unavailable: the disk is not connected"
        );
        assert_eq!(
            space.plane.state.read().unwrap().computers[&computer].workspace,
            "/home/ada/Neha",
            "the refused change leaves the record untouched"
        );
        assert_eq!(link.reported_workspace(), None);
    }

    #[tokio::test]
    async fn only_the_owner_changes_a_workspace_and_only_for_local_or_ssh_computers() {
        let (space, account, local) = local_computer_space("/home/ada/Neha").await;
        let hosted = Id::new();
        let ssh = Id::new();
        space
            .record(
                Id::new(),
                "workspace-kinds-setup",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(account.id),
                        json!({
                            "computer": hosted,
                            "owner": account.id,
                            "kind": "hosted",
                            "workspace": "/tmp/hosted",
                            "name": "Hosted",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(account.id),
                        json!({
                            "computer": ssh,
                            "owner": account.id,
                            "kind": "ssh",
                            "workspace": "/srv",
                            "name": "Build",
                            "sharing": "shared",
                            "ssh": {
                                "host": "build.example.com",
                                "port": 22,
                                "username": "ada",
                                "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                                "auth_kind": "private_key",
                                "read_only": false,
                            },
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let links = crate::computer_link::ComputerLinks::new();
        let mut context = space.context();
        context.links = &links;

        // Another User cannot learn or change the owner's Computer.
        let other = Account {
            id: Id::new(),
            display_name: "Eve".to_owned(),
            is_admin: false,
            role: neha::role::Role::Member,
        };
        let error = computer_update(
            &context,
            &other,
            Id::new(),
            "foreign-workspace".to_owned(),
            workspace_update(local, Some("/home/ada/Work")),
        )
        .await
        .err()
        .expect("a foreign update is refused");
        assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
        assert_eq!(error.message(), "no such Computer");

        // A Hosted Computer works only in its Workspace.
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "hosted-workspace".to_owned(),
            workspace_update(hosted, Some("/home/ada/Work")),
        )
        .await
        .err()
        .expect("a Hosted Computer refuses a workspace change");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert_eq!(
            error.message(),
            "only a Local or SSH Computer changes its working directory"
        );

        // An SSH Computer's default remote directory is recorded directly,
        // with the same path rules as its own settings command.
        let outcome = computer_update(
            &context,
            &account,
            Id::new(),
            "ssh-workspace".to_owned(),
            workspace_update(ssh, Some("/srv/project")),
        )
        .await
        .expect("an SSH workspace change commits");
        assert_eq!(outcome.result["workspace"], "/srv/project");
        assert_eq!(
            space.plane.state.read().unwrap().computers[&ssh].workspace,
            "/srv/project"
        );
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            "ssh-relative".to_owned(),
            workspace_update(ssh, Some("project")),
        )
        .await
        .err()
        .expect("a relative SSH directory is refused");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert!(
            error.message().contains("must be an absolute path"),
            "{error}"
        );
        // An empty value clears the default remote directory.
        let cleared = computer_update(
            &context,
            &account,
            Id::new(),
            "ssh-clear".to_owned(),
            workspace_update(ssh, Some("")),
        )
        .await
        .expect("clearing the SSH default directory commits");
        assert_eq!(cleared.result["workspace"], "");
        assert_eq!(
            space.plane.state.read().unwrap().computers[&ssh].workspace,
            ""
        );
    }

    #[tokio::test]
    async fn a_connected_local_computer_shows_the_workspace_its_daemon_reports() {
        let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
        let links = crate::computer_link::ComputerLinks::new();
        let (link, _outgoing) =
            connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
        let context = space.context();
        let view = space.plane.state.read().unwrap().computers[&computer].clone();
        let seen = viewed_computer(
            &view,
            context.runtime,
            &links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        );
        assert_eq!(
            seen.workspace, "/home/ada/Neha",
            "without a report the record names the directory"
        );

        link.set_reported_workspace(Some("/home/ada/Live".to_owned()));
        let seen = viewed_computer(
            &view,
            context.runtime,
            &links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        );
        assert_eq!(
            seen.workspace, "/home/ada/Live",
            "a connected daemon's report wins over the record"
        );
        let other = viewed_computer_for(
            &view,
            context.runtime,
            &links,
            context.ssh,
            context.worker,
            context.compute_meter(),
            account.id,
            Id::new(),
        );
        assert_eq!(
            other.workspace, "",
            "another User never learns the owner's directory"
        );

        link.set_reported_workspace(Some(String::new()));
        let seen = viewed_computer(
            &view,
            context.runtime,
            &links,
            context.ssh,
            context.worker,
            context.compute_meter(),
        );
        assert_eq!(
            seen.workspace, "/home/ada/Neha",
            "an empty report names no directory and keeps the record"
        );
    }
}
