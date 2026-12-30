//! The Computer runtime one Run's actions work through.
//!
//! The Bot loop only consumes [`RunActionRuntime`]; this app adapter binds the
//! Space's process-local, channel, or SSH runtime and reports their stale,
//! digest, and process capabilities.

use std::sync::Arc;

use crate::remote::RemoteRuntime;
use neha::id::Id;
use neha_computer::{Action, ActionResult, ByteError, ComputerRuntime, LocalRuntime};
use neha_ssh::{SshPool, SshRuntime, SshTarget};

/// Returns the Local Computer working directory a Run pins when it starts.
///
/// A Run fixes the root it started in, so changing the owner's working
/// directory applies to later Runs and leaves an in-flight Run on the root it
/// opened. Only a Local Computer pins one; a Hosted sandbox or an SSH host has
/// no such setting.
pub(crate) fn pinned_workspace(
    links: &crate::computer_link::ComputerLinks,
    computer: Id,
    kind: &str,
    recorded: &str,
) -> Option<String> {
    if kind != "local" {
        return None;
    }
    links
        .link(computer)
        .and_then(|link| link.reported_workspace())
        .or_else(|| {
            let directory = recorded.trim();
            (!directory.is_empty()).then(|| recorded.to_owned())
        })
}

/// Returns the Local Computer working directory one Run works under and keeps
/// that choice for the rest of the Run.
///
/// The first bind pins the directory the Run started with; later binds in the
/// same Space process reuse it, so a mid-Run workspace change cannot move an
/// in-flight Run or the prompt it rebuilds after compaction. The pinned
/// directory is kept only while its Run is active, so the table stays bounded.
pub(crate) fn pinned_workspace_for_run(
    plane: &crate::commands::plane::CommandPlane,
    run: Id,
    computer: Id,
    kind: &str,
    recorded: &str,
) -> Option<String> {
    if let Some(workspace) = plane
        .runtime
        .lock()
        .ok()
        .and_then(|runtime| runtime.run_workspace(run, computer))
    {
        return Some(workspace);
    }
    let workspace = pinned_workspace(&plane.links, computer, kind, recorded)?;
    let active: Vec<Id> = plane
        .state
        .read()
        .map(|state| {
            state
                .runs
                .values()
                .filter(|run| run.status.is_active())
                .map(|run| run.id)
                .collect()
        })
        .unwrap_or_default();
    if let Ok(mut runtime) = plane.runtime.lock() {
        runtime.retain_run_workspaces(|run| active.contains(&run));
        runtime.insert_run_workspace(run, computer, workspace.clone());
    }
    Some(workspace)
}

// A Run wraps one runtime in an `Arc`, so the enum's in-place size does not
// grow the Run; boxing the remote variant would only add an indirection to
// every match.
#[allow(clippy::large_enum_variant)]
pub(crate) enum RunRuntime {
    /// A workspace inside the Space.
    Managed(LocalRuntime),
    /// A Bot's folder on a real Computer, across its channel.
    Remote(RemoteRuntime),
    /// An SSH Computer, dialed by this process and never through a channel.
    Ssh(SshRuntime),
}

/// Builds the runtime one Run's actions use on an SSH Computer.
///
/// The Run's working directory, when it names one, is the remote base
/// directory; otherwise the Computer's recorded workspace is. A Computer whose
/// recorded settings cannot be read fails here, before any action reaches a
/// host this process cannot identify.
///
/// The settings and the generation come from one
/// [`SshPool::consistent`](neha_ssh::SshPool::consistent) snapshot: taking
/// them in two steps would let a settings change land between them and leave a
/// runtime that believes the old settings are current. The returned generation
/// is the one the runtime holds, for a caller that caches the runtime by
/// generation.
pub(crate) async fn ssh_runtime(
    pool: Arc<SshPool>,
    state: neha_record::state::StateRef<'_>,
    computer: Id,
    cwd: Option<&str>,
    timeout: std::time::Duration,
) -> Result<(RunRuntime, u64), String> {
    // The settings and the credential a dial reads must belong to the same
    // moment, and this snapshot's generation must be that moment's: otherwise
    // an update could land between the two reads and the runtime would hold
    // the old settings while claiming the new generation.
    let ((config, workspace), generation) = pool
        .consistent(computer, || async {
            let view = state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?
                .computers
                .get(&computer)
                .cloned()
                .ok_or_else(|| "the SSH Computer does not exist".to_owned())?;
            let config = view
                .ssh
                .ok_or_else(|| "the SSH Computer's connection settings are missing".to_owned())?;

            Ok((config, view.working_dir))
        })
        .await?;
    let target = SshTarget {
        computer,
        config,
        workspace,
    };
    let runtime = SshRuntime::new(
        pool,
        target,
        generation,
        timeout,
        neha_computer::picture::encode_image,
    );
    let runtime = match cwd {
        Some(cwd) => runtime.with_working_dir(cwd),
        None => runtime,
    };

    Ok((RunRuntime::Ssh(runtime), generation))
}

impl RunRuntime {
    /// Returns the Local Computer working directory this runtime pinned, when
    /// it has one.
    pub(crate) fn pinned_workspace(&self) -> Option<String> {
        match self {
            Self::Remote(runtime) => runtime.pinned_workspace(),
            Self::Managed(_) | Self::Ssh(_) => None,
        }
    }

    /// Returns why nothing more may run on this Run's Computer.
    ///
    /// An SSH Computer keeps the settings and credential its Run started with,
    /// but the owner may change them while the Run works. The pool's generation
    /// then moved past the runtime's snapshot, and an action dispatched now
    /// would reach a host under settings this Run never agreed to. The dispatch
    /// checks here before it sends anything, so the refusal never dials.
    pub(crate) fn stale_reason(&self) -> Option<String> {
        match self {
            Self::Ssh(runtime) => runtime
                .is_stale()
                .then(|| neha_ssh::CHANGED_AFTER_START.to_owned()),
            Self::Managed(_) | Self::Remote(_) => None,
        }
    }

    /// The digest of the SSH settings this runtime holds, when it acts on an
    /// SSH Computer.
    ///
    /// An approval card records the digest of each SSH Computer it was
    /// written for. Dispatch compares that record with the runtime it bound —
    /// the one the action will actually use — so a card whose Computer changed
    /// while it waited cannot read from or write to another machine. A Local
    /// or Hosted Computer has its own fence and no digest.
    pub(crate) fn ssh_settings_digest(&self) -> Option<String> {
        match self {
            Self::Ssh(runtime) => Some(runtime.settings_digest()),
            Self::Managed(_) | Self::Remote(_) => None,
        }
    }

    /// Formats a preflight bind failure with the runtime's own refusal shape
    /// (preserving the queue-exhausted non-Computer fallback hint on Remote
    /// Hosted runtimes).
    pub(crate) fn bind_failure_result(&self, reason: String) -> ActionResult {
        match self {
            Self::Remote(runtime) => runtime.bind_failure_result(reason),
            Self::Managed(_) | Self::Ssh(_) => ActionResult::failed(reason),
        }
    }

    /// Binds this runtime's Computer before a caller re-checks the Run.
    ///
    /// A Managed Computer already runs in this process. A Remote one may bind
    /// its channel lazily, so the checks that decide whether a frame may leave
    /// run after this and name the machine that will receive it.
    pub(crate) async fn bind(&self) -> Result<(), String> {
        match self {
            Self::Managed(_) => Ok(()),
            Self::Remote(runtime) => runtime.bind().await,
            // An SSH Computer is dialed as the frame is sent, not bound ahead.
            Self::Ssh(_) => Ok(()),
        }
    }

    /// Serves one managed process call on this Computer.
    ///
    /// A managed Computer runs its sessions inside this process; a real one
    /// sends the call over its channel. The stop carries the Computer cursors
    /// the Space stopped reading at, so a session's last output still reaches
    /// the Model.
    ///
    /// `authorize` has the last word before a frame enters the channel's
    /// queue. A managed Computer queues nothing: its call follows the
    /// caller's own check with nothing awaiting in between.
    pub(crate) async fn process(
        &self,
        bot: Id,
        run: Id,
        call: neha_computer::ProcessCall,
        cursors: neha_computer::local::ProcessCursors,
        authorize: impl FnMut() -> Option<String> + Send,
    ) -> neha_computer::ActionResult {
        match self {
            Self::Managed(runtime) => runtime.process(bot, run, call, cursors).await,
            Self::Remote(runtime) => runtime.process(run, call, cursors, authorize).await,
            Self::Ssh(_) => neha_computer::ActionResult::failed(
                "an SSH Computer does not run managed process sessions; run them on a Computer this Space hosts"
                    .to_owned(),
            ),
        }
    }

    /// Replaces the environment the next action sees.
    ///
    /// The Vault is resolved per action, so an entry the User removes while the
    /// Bot works stops arriving at the next one. An SSH Computer receives no
    /// environment at all: its host never holds the Space's token, and a
    /// credential is never handed to a machine the Space cannot fence.
    pub(crate) fn set_env(&self, env: Vec<(String, String)>) {
        match self {
            Self::Managed(runtime) => runtime.set_env(env),
            Self::Remote(runtime) => runtime.set_env(env),
            Self::Ssh(_) => {}
        }
    }

    /// Replaces the secret files the next action receives.
    ///
    /// The Space never writes these bytes itself: the Computer receives them
    /// with the action and lands them in its own sandbox, then removes them when
    /// the action ends. An SSH Computer receives none: there is no sandbox on
    /// its host that could remove them after the action.
    pub(crate) fn set_secret_files(&self, files: Vec<(String, String)>) {
        match self {
            Self::Managed(runtime) => runtime.set_secret_files(files),
            Self::Remote(runtime) => runtime.set_secret_files(files),
            Self::Ssh(_) => {}
        }
    }

    /// Takes the side-channel window preview from the last Remote action.
    ///
    /// This is independent of the Model picture slot. Managed and SSH Computers
    /// do not produce application window previews.
    pub(crate) fn take_ui_preview(&self) -> Option<neha::computer::WindowPreview> {
        match self {
            Self::Remote(runtime) => runtime.take_ui_preview(),
            Self::Managed(_) | Self::Ssh(_) => None,
        }
    }
}

impl RunRuntime {
    /// Runs one action, naming the screen generation a screen-input action was
    /// decided from.
    ///
    /// The generation reaches a real Computer's channel; a Computer the Space
    /// runs in its own process has no screen to judge it against.
    #[allow(clippy::manual_async_fn)]
    pub(crate) fn execute_screen(
        &self,
        action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_screen_with_wake(action, screen_generation, true)
    }

    /// Runs one screen action on an already-bound channel without awaiting a
    /// cold Worker wake while the caller holds `screen_geometry`.
    #[allow(clippy::manual_async_fn)]
    pub(crate) fn execute_screen_bound(
        &self,
        action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_screen_with_wake(action, screen_generation, false)
    }

    #[allow(clippy::manual_async_fn)]
    fn execute_screen_with_wake(
        &self,
        action: Action,
        screen_generation: Option<u64>,
        allow_wake: bool,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            let started = std::time::Instant::now();
            let result = match self {
                Self::Managed(runtime) => runtime.execute(action).await,
                Self::Remote(runtime) if allow_wake => {
                    runtime.execute_at(action, screen_generation).await
                }
                Self::Remote(runtime) => runtime.execute_at_bound(action, screen_generation).await,
                // An SSH Computer has no screen, so no generation can judge
                // its actions: the runtime refuses every screen action.
                Self::Ssh(runtime) => runtime.execute(action).await,
            };
            crate::metrics::install().action(
                &format!("{:?}", result.status).to_lowercase(),
                started.elapsed().as_secs_f64(),
            );
            result
        }
    }
}

impl ComputerRuntime for RunRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_screen(action, None)
    }

    fn take_picture(&self) -> Option<neha_computer::Picture> {
        match self {
            Self::Managed(runtime) => runtime.take_picture(),
            Self::Remote(runtime) => runtime.take_picture(),
            Self::Ssh(runtime) => runtime.take_picture(),
        }
    }

    fn take_pictures(&self) -> Vec<neha_computer::Picture> {
        match self {
            Self::Managed(runtime) => runtime.take_pictures(),
            Self::Remote(runtime) => runtime.take_pictures(),
            Self::Ssh(runtime) => runtime.take_pictures(),
        }
    }

    fn put_picture(&self, picture: neha_computer::Picture) {
        match self {
            Self::Managed(runtime) => runtime.put_picture(picture),
            Self::Remote(runtime) => runtime.put_picture(picture),
            Self::Ssh(runtime) => runtime.put_picture(picture),
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let path = path.to_owned();
        async move {
            match self {
                Self::Managed(runtime) => runtime.read_bytes(&path).await,
                Self::Remote(runtime) => runtime.read_bytes(&path).await,
                Self::Ssh(runtime) => runtime.read_bytes(&path).await,
            }
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send {
        let path = path.to_owned();
        async move {
            match self {
                Self::Managed(runtime) => runtime.write_bytes(&path, bytes).await,
                Self::Remote(runtime) => runtime.write_bytes(&path, bytes).await,
                Self::Ssh(runtime) => runtime.write_bytes(&path, bytes).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer_link::{AccessCapabilities, ComputerLinks, ScreenDeclaration};

    #[test]
    fn a_run_pins_a_local_computers_reported_or_recorded_workspace() {
        let links = ComputerLinks::new();
        let local = Id::new();
        let hosted = Id::new();
        let ssh = Id::new();
        assert_eq!(
            pinned_workspace(&links, local, "local", "/home/ada/Neha").as_deref(),
            Some("/home/ada/Neha"),
            "an offline Local Computer pins its recorded workspace"
        );
        assert_eq!(pinned_workspace(&links, local, "local", "  "), None);
        assert_eq!(
            pinned_workspace(&links, hosted, "hosted", "/tmp/hosted"),
            None
        );
        assert_eq!(pinned_workspace(&links, ssh, "ssh", "/srv"), None);

        let (frames, _outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link = links.connect_with_version(
            local,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        link.set_reported_workspace(Some("/home/ada/Live".to_owned()));
        assert_eq!(
            pinned_workspace(&links, local, "local", "/home/ada/Neha").as_deref(),
            Some("/home/ada/Live"),
            "a connected daemon's report wins over the record"
        );
    }
}
