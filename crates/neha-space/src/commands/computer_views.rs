//! Computer views clients read, including MCP-facing and viewer-scoped fields.
//!
//! A Computer's record holds the durable facts; this process's channel, SSH,
//! Worker, and update observations are overlaid on them here. Computer
//! listing, Bot views, and the attention digest assemble one Computer through
//! the same view, so a machine never looks different by command family.

use std::sync::Arc;

use neha::id::Id;
use neha_record::state::{ComputerView, State};
use neha_ssh::{SshPool, SshStatus};

use super::context::Computers;
use crate::compute_meter::ComputeMeter;
use crate::computer_link::{AccessCapabilities, ComputerLinks};
use crate::state::SharedRuntime;
use crate::workers::{WorkerPhase, WorkerRuntime};

/// Returns the Computer-local MCP server snapshot one owner may see.
///
/// A greeting is the only frame that lists configured servers, and only a
/// connected daemon reports one. `None` means unknown — offline, SSH, or a
/// process-local Hosted Computer with no daemon link — and is shown
/// differently from a known empty list.
pub(crate) fn computer_mcp_snapshot(
    kind: &str,
    computer: Id,
    links: &ComputerLinks,
) -> Option<Vec<neha::computer::McpServerInfo>> {
    if kind == "ssh" || !computer_mcp_channel_ready(computer, links) {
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
    if kind == "ssh" || !computer_mcp_channel_ready(computer, links) {
        return None;
    }
    links.mcp_error(computer)
}

/// Whether the Computer's live channel supports Computer MCP tools.
fn computer_mcp_channel_ready(computer: Id, links: &ComputerLinks) -> bool {
    links.has_capability(computer, neha::computer::COMPUTER_MCP_CAPABILITY)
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
    runtime: &SharedRuntime,
    links: &ComputerLinks,
    ssh: &SshPool,
    worker: Option<&WorkerRuntime>,
    meter: Option<&Arc<ComputeMeter>>,
    owner: Id,
    viewer: Id,
) -> ComputerView {
    let mut view = viewed_computer(computer, runtime, links, ssh, worker, meter);
    if viewer != owner {
        view.working_dir = String::new();
        view.max_background_processes_pinned = None;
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

    if viewer != computer.owner || viewer != owner || computer.kind != "local" {
        view.app_grants.clear();
        view.require_foreground_consent = None;
    }

    if viewer != computer.owner || viewer != owner {
        view.screen_viewers = None;
        // Update details belong to the Computer's owner. Another reader
        // learns only that the machine is blocked on an update or a newer
        // Space, never its target version, build id, update path, or the
        // capabilities its version lacks.
        view.update_target_version = None;
        view.update_target_build_id = None;
        view.update_capability = None;
        view.missing_capabilities = None;
        // The update policy and the live progress are the owner's alone too.
        view.update_policy = None;
        view.update_progress = None;
        view.desktop_auto_install = None;
        view.desktop_power = None;
        view.update_status = view.update_status.filter(|status| {
            matches!(
                status,
                neha::computer::ComputerUpdateStatus::UpdateRequired
                    | neha::computer::ComputerUpdateStatus::SpaceOutdated
            )
        });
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
    runtime: &SharedRuntime,
    links: &ComputerLinks,
    ssh: &SshPool,
    worker: Option<&WorkerRuntime>,
    meter: Option<&Arc<ComputeMeter>>,
) -> ComputerView {
    let mut computer = computer.clone();
    // Queue state is process-local Worker observation; only the hosted
    // Worker overlay below may set it.
    computer.queued = None;
    // Update state comes only from a Local Computer's live channel facts;
    // Hosted and SSH Computers never report any.
    computer.update_status = None;
    computer.update_target_version = None;
    computer.update_target_build_id = None;
    computer.update_capability = None;
    computer.missing_capabilities = None;
    computer.max_background_processes = None;
    computer.max_background_processes_pinned = None;
    computer.desktop_auto_install = None;
    computer.desktop_power = None;
    computer.update_progress = None;
    // A non-Local Computer never has an update policy, whatever a damaged
    // row says. Application grants and foreground consent are Local-only too.
    if computer.kind != "local" {
        computer.update_policy = None;
        computer.app_grants.clear();
        computer.require_foreground_consent = None;
    }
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
        computer.working_dir = runtime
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
    if computer.kind == "local" {
        computer.max_background_processes = links
            .max_background_processes(computer.id)
            .and_then(|limit| u32::try_from(limit).ok());
        computer.max_background_processes_pinned =
            links.max_background_processes_pinned(computer.id);
        computer.desktop_auto_install = links.desktop_auto_install(computer.id);
        computer.desktop_power = links.desktop_power(computer.id);
    } else if computer.kind == "hosted" {
        if links.hosted_workers() {
            computer.max_background_processes = links
                .max_background_processes(computer.id)
                .and_then(|limit| u32::try_from(limit).ok());
            computer.max_background_processes_pinned =
                links.max_background_processes_pinned(computer.id);
        } else {
            computer.max_background_processes =
                u32::try_from(neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER).ok();
            computer.max_background_processes_pinned = Some(true);
        }
    }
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
        // A channel that just came up is awake even if the Worker phase
        // update has not caught up yet: never report `online` and `queued`
        // at once.
        let queued = !computer.online && phase == WorkerPhase::Queued;
        computer.queued = queued.then_some(true);
        // An older client only knows the starting flag, so a restoring
        // Computer keeps it set while the optional restoring flag tells a
        // newer client which kind of start is in progress. A queued Worker
        // keeps the legacy starting flag set and asleep clear so an older
        // client still shows wake progress while it waits for a slot.
        computer.starting =
            queued || (!computer.online && (phase == WorkerPhase::Starting || restoring));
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
            computer.working_dir = reported;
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
        let access = known.unwrap_or_else(|| {
            AccessCapabilities::unsupported_for_workspace(&computer.working_dir)
        });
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
        // The live channel, maintenance connection, or last rejection decides
        // where this machine stands against the Space's target version.
        if let Some(info) = links.update_info(computer.id) {
            computer.update_status = Some(info.status);
            computer.update_target_version = info.target_version;
            computer.update_target_build_id = info.target_build_id;
            computer.update_capability = info.capability;
            computer.update_progress = info.progress;
            computer.missing_capabilities =
                (!info.missing_capabilities.is_empty()).then_some(info.missing_capabilities);
        }
    }

    // A billed Desktop reports when its session opened and why it will stop.
    // Both facts are process-local; the record holds neither.
    if computer.kind == "hosted" && links.hosted_workers() {
        computer.awake_since = meter.and_then(|meter| meter.awake_since(computer.id));
        computer.draining_reason = worker.and_then(|worker| worker.draining_reason(computer.id));
    }

    computer
}

/// Returns every update notice one owner's Local Computers contribute to an
/// attention list, digest, or summary.
///
/// Only the owner's own Local Computers appear. A Computer that is up to date
/// or updating contributes nothing, while one with an available or required
/// update, or one running a newer Neha than this Space, appears once. The
/// order is deterministic by name and identifier.
pub(crate) fn computer_update_notices(
    computers: &Computers<'_>,
    state: &State,
    owner: Id,
) -> Option<Vec<neha::computer::ComputerUpdateNotice>> {
    let mut notices: Vec<neha::computer::ComputerUpdateNotice> = state
        .computers
        .values()
        .filter(|computer| computer.owner == owner && computer.kind == "local")
        .filter_map(|computer| {
            let view = viewed_computer(
                computer,
                computers.runtime,
                computers.links,
                computers.ssh,
                computers.worker.map(AsRef::as_ref),
                computers.compute_meter,
            );
            let status = view.update_status?;
            if !matches!(
                status,
                neha::computer::ComputerUpdateStatus::UpdateAvailable
                    | neha::computer::ComputerUpdateStatus::UpdateRequired
                    | neha::computer::ComputerUpdateStatus::SpaceOutdated
            ) {
                return None;
            }
            Some(neha::computer::ComputerUpdateNotice {
                computer_id: view.id,
                name: view.name,
                status,
                target_version: view.update_target_version,
                target_build_id: view.update_target_build_id,
                missing_capabilities: view.missing_capabilities.unwrap_or_default(),
                update_capability: view.update_capability,
            })
        })
        .collect();
    notices.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.computer_id.cmp(&right.computer_id))
    });
    (!notices.is_empty()).then_some(notices)
}
