//! Computer views clients read, including MCP-facing and viewer-scoped fields.

use super::*;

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
